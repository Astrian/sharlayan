//! Overlay Popovers & Modals (`ui/views/modals.rs`):
//! 1. Account Logout Popover (bottom-left)
//! 2. Data Center Selector Popover (bottom-right)
//! 3. Settings & Client Integrity Modal (`2s 快速校验` / `深度修复` / `主题切换` / 次级入口)

use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, mouse_area, row, rule, text,
    vertical_space,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};
use sharlayan_cn::news::SECONDARY_PORTAL_LINKS;
use sharlayan_core::region::DataCenterRoute;

use crate::ui::focus::FocusId;
use crate::ui::theme::{
    card_style, focusable_ghost_button, focusable_outline_button, PaletteTokens, FONT_BODY,
    FONT_LG, FONT_MD, FONT_SM, FONT_XS, RADIUS_LG, RADIUS_MD, RADIUS_SM,
};
use crate::ui::views::{controller_badge, status_dot, UiMessage};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveModal {
    None,
    AccountPopover,
    AreaPopover,
    Settings,
}

pub fn view_account_popover<'a>(
    p: PaletteTokens,
    focus: FocusId,
    account_masked: &'a str,
) -> Element<'a, UiMessage> {
    let card = container(
        column![
            text("当前登录账号").size(FONT_XS).color(p.text_muted),
            text(account_masked).size(FONT_MD).color(p.text_primary),
            horizontal_rule(1).style(move |_| rule::Style {
                color: p.border_subtle,
                width: 1,
                radius: 0.0.into(),
                fill_mode: rule::FillMode::Full,
            }),
            button(
                row![
                    controller_badge(p, "A", false),
                    text("退出当前账号 / 切换账号")
                        .size(FONT_BODY)
                        .color(p.danger),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([10.0, 14.0]))
            .width(Length::Fill)
            .style(focusable_outline_button(
                p,
                focus == FocusId::AccountLogoutConfirm,
                RADIUS_SM,
            ))
            .on_press(UiMessage::ConfirmLogout),
            button(
                row![
                    controller_badge(p, "B", false),
                    text("返回主界面").size(FONT_SM),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([8.0, 14.0]))
            .width(Length::Fill)
            .style(focusable_ghost_button(
                p,
                focus == FocusId::AccountPopoverClose,
                false,
                RADIUS_SM,
            ))
            .on_press(UiMessage::CloseActiveModal),
        ]
        .spacing(10)
        .width(Length::Fixed(290.0)),
    )
    .padding(18.0)
    .style(card_style(p, RADIUS_LG));

    backdrop_wrapper(
        p,
        column![
            vertical_space(),
            row![card, horizontal_space()],
        ]
        .padding(Padding {
            top: 20.0,
            right: 20.0,
            bottom: 96.0,
            left: 20.0,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into(),
    )
}

pub fn view_area_popover<'a>(
    p: PaletteTokens,
    focus: FocusId,
    routes: &'a [DataCenterRoute],
    selected_area_id: &'a str,
) -> Element<'a, UiMessage> {
    let mut col = column![
        row![
            text("选择游戏大区").size(FONT_MD).color(p.text_primary),
            horizontal_space(),
            controller_badge(p, "B", false),
            text("关闭").size(FONT_XS).color(p.text_muted),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    ]
    .spacing(8)
    .width(Length::Fixed(320.0));

    for (idx, r) in routes.iter().enumerate() {
        let is_sel = r.effective_area_id() == selected_area_id;
        let is_foc = focus == FocusId::AreaOption(idx);
        let dot_c = if r.is_open { p.accent } else { p.danger };

        col = col.push(
            button(
                row![
                    status_dot(dot_c),
                    text(&r.name).size(FONT_MD),
                    horizontal_space(),
                    text(&r.status_label).size(FONT_XS).color(p.text_secondary),
                    if is_sel {
                        text("✓").size(FONT_MD).color(p.accent)
                    } else {
                        text("")
                    },
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([12.0, 14.0]))
            .width(Length::Fill)
            .style(focusable_ghost_button(p, is_foc, is_sel, RADIUS_MD))
            .on_press(UiMessage::SelectDataCenter(
                r.effective_area_id().to_string(),
            )),
        );
    }

    backdrop_wrapper(
        p,
        column![
            vertical_space(),
            row![
                horizontal_space(),
                container(col)
                    .padding(18.0)
                    .style(card_style(p, RADIUS_LG)),
            ],
        ]
        .padding(Padding {
            top: 20.0,
            right: 264.0,
            bottom: 96.0,
            left: 20.0,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .into(),
    )
}

pub fn view_settings_modal<'a>(
    p: PaletteTokens,
    focus: FocusId,
    storage_summary: &'a str,
    verify_banner: &'a str,
    busy: bool,
) -> Element<'a, UiMessage> {
    let verify_row = row![
        button(
            column![
                text("2 秒快速完整性校验").size(FONT_BODY),
                text("比对元数据索引，秒级排查异常缺失").size(FONT_XS).color(p.text_secondary),
            ]
            .spacing(3),
        )
        .padding(Padding::from([12.0, 16.0]))
        .width(Length::FillPortion(1))
        .style(focusable_outline_button(
            p,
            focus == FocusId::SettingsFastVerify,
            RADIUS_MD,
        ))
        .on_press_maybe((!busy).then_some(UiMessage::StartVerify {
            deep_and_repair: false,
        })),
        button(
            column![
                text("深度全量校验与单文件修复").size(FONT_BODY),
                text("逐字节重算 MD5 并自动拉取受损文件").size(FONT_XS).color(p.text_secondary),
            ]
            .spacing(3),
        )
        .padding(Padding::from([12.0, 16.0]))
        .width(Length::FillPortion(1))
        .style(focusable_outline_button(
            p,
            focus == FocusId::SettingsDeepRepair,
            RADIUS_MD,
        ))
        .on_press_maybe((!busy).then_some(UiMessage::StartVerify {
            deep_and_repair: true,
        })),
    ]
    .spacing(12);

    let theme_label = if p.is_dark {
        "当前外观：深色模式（点击切换为官方浅灰白风格）"
    } else {
        "当前外观：官方浅灰白风格（点击切换为掌机深色模式）"
    };
    let theme_btn = button(text(theme_label).size(FONT_BODY))
        .padding(Padding::from([12.0, 16.0]))
        .width(Length::Fill)
        .style(focusable_outline_button(
            p,
            focus == FocusId::SettingsToggleTheme,
            RADIUS_MD,
        ))
        .on_press(UiMessage::ToggleDarkMode);

    let mut sec_links = row![].spacing(10);
    for (idx, &(label, url)) in SECONDARY_PORTAL_LINKS.iter().enumerate() {
        sec_links = sec_links.push(
            button(text(label).size(FONT_SM))
                .padding(Padding::from([10.0, 14.0]))
                .width(Length::FillPortion(1))
                .style(focusable_outline_button(
                    p,
                    focus == FocusId::SettingsSecondaryLink(idx),
                    RADIUS_SM,
                ))
                .on_press(UiMessage::OpenExternalUrl(url.to_string())),
        );
    }

    let mut modal_col = column![
        row![
            text("设置与客户端维护").size(FONT_LG).color(p.text_primary),
            horizontal_space(),
            button(
                row![
                    controller_badge(p, "B", false),
                    text("关闭").size(FONT_SM),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([6.0, 12.0]))
            .style(focusable_ghost_button(
                p,
                focus == FocusId::SettingsClose,
                false,
                RADIUS_SM,
            ))
            .on_press(UiMessage::CloseActiveModal),
        ]
        .align_y(Alignment::Center),
        text(storage_summary).size(FONT_XS).color(p.text_muted),
        horizontal_rule(1).style(move |_| rule::Style {
            color: p.border_subtle,
            width: 1,
            radius: 0.0.into(),
            fill_mode: rule::FillMode::Full,
        }),
        text("客户端校验与修复").size(FONT_SM).color(p.text_secondary),
        verify_row,
    ]
    .spacing(12)
    .width(Length::Fixed(640.0));

    if !verify_banner.is_empty() {
        modal_col = modal_col.push(
            container(text(verify_banner).size(FONT_SM).color(p.accent_active))
                .padding(Padding::from([8.0, 12.0]))
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(p.accent_soft_bg)),
                    border: Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: RADIUS_SM.into(),
                    },
                    ..Default::default()
                }),
        );
    }

    modal_col = modal_col
        .push(text("界面外观").size(FONT_SM).color(p.text_secondary))
        .push(theme_btn)
        .push(text("更多官方服务").size(FONT_SM).color(p.text_secondary))
        .push(sec_links);

    backdrop_wrapper(
        p,
        container(
            container(modal_col)
                .padding(24.0)
                .style(card_style(p, RADIUS_LG)),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into(),
    )
}

fn backdrop_wrapper<'a>(
    p: PaletteTokens,
    inner: Element<'a, UiMessage>,
) -> Element<'a, UiMessage> {
    mouse_area(
        container(inner)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(p.bg_overlay)),
                ..Default::default()
            }),
    )
    .on_press(UiMessage::CloseActiveModal)
    .into()
}
