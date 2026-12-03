//! 3-Tab Main Dashboard Upper Content (`ui/views/dashboard.rs`):
//! - Tab 0 (`DashboardTab::News`): Official Banners + News / Topics feed + Portal shortcuts
//! - Tab 1 (`DashboardTab::SystemStat`): Target Data Center selector (`进入大区`) + Live World Status
//! - Tab 2 (`DashboardTab::Pref`): Client Integrity Verify / Repair, Theme toggle & Official Services

use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, image, row, rule, scrollable,
    text,
};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length, Padding};
use sharlayan_cn::news::{
    CnAreaWorldGroup, CnBannerItem, CnNewsBadge, CnNewsItem, PRIMARY_PORTAL_LINKS,
    SECONDARY_PORTAL_LINKS,
};
use sharlayan_core::region::DataCenterRoute;

use crate::ui::focus::{DashboardTab, FocusId};
use crate::ui::theme::{
    card_style, focusable_ghost_button, focusable_outline_button, PaletteTokens, FOCUS_RING_WIDTH,
    FONT_BODY, FONT_LG, FONT_MD, FONT_SM, FONT_XS, RADIUS_LG, RADIUS_MD, RADIUS_PILL, RADIUS_SM,
};
use crate::ui::views::{controller_badge, status_dot, UiMessage};

pub struct DashboardUpperProps<'a> {
    pub palette: PaletteTokens,
    pub focus: FocusId,
    pub active_tab: DashboardTab,
    pub version_label: &'a str,

    // Tab 0: News
    pub banners: &'a [CnBannerItem],
    pub active_banner_idx: usize,
    pub active_banner_image: Option<&'a image::Handle>,
    pub active_news_tab: usize, // 0 = NEWS, 1 = TOPICS
    pub news_items: &'a [CnNewsItem],
    pub topic_items: &'a [CnNewsItem],

    // Tab 1: SystemStat + Target Data Center selection
    pub routes: &'a [DataCenterRoute],
    pub selected_area_id: &'a str,
    pub world_groups: &'a [CnAreaWorldGroup],
    pub active_world_area_idx: usize,

    // Tab 2: Pref
    pub storage_summary: &'a str,
    pub verify_banner: &'a str,
    pub verify_or_patch_busy: bool,
    pub error_banner: Option<&'a str>,
}

pub fn view_upper_content<'a>(props: DashboardUpperProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;
    let tab_body: Element<'a, UiMessage> = match props.active_tab {
        DashboardTab::News => view_news_tab(&props, p),
        DashboardTab::SystemStat => view_system_stat_tab(&props, p),
        DashboardTab::Pref => view_pref_tab(&props, p),
    };

    // Keep upper content left-aligned (`max_width = 684px`) so the 7.0 artwork on the right side
    // of `m_def.jpg` remains unobstructed and flows cleanly behind the frosted bottom bar.
    container(
        row![
            container(tab_body)
                .width(Length::Fixed(684.0))
                .height(Length::Fill),
            horizontal_space(),
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .padding(Padding {
        top: 16.0,
        right: 16.0,
        bottom: 4.0,
        left: 16.0,
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn translucent_panel_style(
    p: PaletteTokens,
    radius: f32,
) -> impl Fn(&iced::Theme) -> container::Style {
    move |theme| {
        let mut base = card_style(p, radius)(theme);
        base.background = Some(Background::Color(if p.is_dark {
            Color::from_rgba(26.0 / 255.0, 32.0 / 255.0, 44.0 / 255.0, 0.88)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.86)
        }));
        base
    }
}

fn view_news_tab<'a>(
    props: &DashboardUpperProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let mut portal_row = row![].spacing(6).align_y(Alignment::Center);
    for (idx, &(label, url)) in PRIMARY_PORTAL_LINKS.iter().enumerate() {
        let focused = props.focus == FocusId::NewsPortal(idx);
        portal_row = portal_row.push(
            button(text(label).size(FONT_SM))
                .padding(Padding::from([5.0, 12.0]))
                .style(focusable_ghost_button(p, focused, false, RADIUS_SM))
                .on_press(UiMessage::OpenExternalUrl(url.to_string())),
        );
    }
    portal_row = portal_row
        .push(horizontal_space())
        .push(text(props.version_label).size(FONT_XS).color(p.text_muted));

    let banner_focused = props.focus == FocusId::BannerCard;
    let current_banner = props.banners.get(props.active_banner_idx);

    let banner_visual: Element<'a, UiMessage> = if let Some(b) = current_banner {
        let inner: Element<'a, UiMessage> = if let Some(img_handle) = props.active_banner_image {
            container(
                image(img_handle.clone())
                    .width(Length::Fill)
                    .height(Length::Fixed(132.0))
                    .content_fit(ContentFit::Contain),
            )
            .width(Length::Fill)
            .height(Length::Fixed(132.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgb8(15, 23, 42))),
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: RADIUS_MD.into(),
                },
                ..Default::default()
            })
            .into()
        } else {
            container(text(&b.title).size(FONT_MD).color(p.text_primary))
                .width(Length::Fill)
                .height(Length::Fixed(132.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
        };

        let footer = container(
            row![
                text(&b.title).size(FONT_SM).color(p.text_primary),
                horizontal_space(),
                text(format!(
                    "{}/{}  [X 切图]",
                    props.active_banner_idx + 1,
                    props.banners.len().max(1)
                ))
                .size(FONT_XS)
                .color(p.text_muted),
            ]
            .align_y(Alignment::Center),
        )
        .padding(Padding::from([6.0, 12.0]))
        .width(Length::Fill);

        button(column![inner, footer].spacing(0))
            .padding(0.0)
            .width(Length::Fill)
            .style(move |_theme, _status| button::Style {
                background: Some(Background::Color(if p.is_dark {
                    Color::from_rgba(26.0 / 255.0, 32.0 / 255.0, 44.0 / 255.0, 0.88)
                } else {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.88)
                })),
                text_color: p.text_primary,
                border: Border {
                    color: if banner_focused {
                        p.accent
                    } else {
                        p.border_subtle
                    },
                    width: if banner_focused { FOCUS_RING_WIDTH } else { 1.0 },
                    radius: RADIUS_MD.into(),
                },
                ..Default::default()
            })
            .on_press(UiMessage::OpenExternalUrl(b.link_url.clone()))
            .into()
    } else {
        container(
            text("正在同步官方活动横幅...")
                .size(FONT_SM)
                .color(p.text_muted),
        )
        .width(Length::Fill)
        .height(Length::Fixed(148.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(translucent_panel_style(p, RADIUS_MD))
        .into()
    };

    let list_slice = if props.active_news_tab == 0 {
        props.news_items
    } else {
        props.topic_items
    };

    let tab_bar = row![
        button(text("新闻公告 NEWS").size(FONT_SM))
            .padding(Padding::from([6.0, 14.0]))
            .style(focusable_ghost_button(
                p,
                props.focus == FocusId::NewsTab(0),
                props.active_news_tab == 0,
                RADIUS_SM,
            ))
            .on_press(UiMessage::SelectNewsTab(0)),
        button(text("活动话题 TOPICS").size(FONT_SM))
            .padding(Padding::from([6.0, 14.0]))
            .style(focusable_ghost_button(
                p,
                props.focus == FocusId::NewsTab(1),
                props.active_news_tab == 1,
                RADIUS_SM,
            ))
            .on_press(UiMessage::SelectNewsTab(1)),
        horizontal_space(),
        controller_badge(p, "Y", false),
        text("刷新").size(FONT_XS).color(p.text_muted),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let mut rows_col = column![].spacing(2);
    if list_slice.is_empty() {
        rows_col = rows_col.push(
            container(text("暂无资讯条目").size(FONT_SM).color(p.text_muted)).padding(16.0),
        );
    } else {
        for (idx, item) in list_slice.iter().enumerate() {
            let row_focused = props.focus == FocusId::NewsItem(idx);
            let mut line = row![
                text(&item.date_short)
                    .size(FONT_XS)
                    .color(p.text_muted)
                    .width(Length::Fixed(86.0)),
            ]
            .spacing(8)
            .align_y(Alignment::Center);

            if let Some(tag) = item.badge.label() {
                let tag_color = match item.badge {
                    CnNewsBadge::Maintenance | CnNewsBadge::Fault => p.danger,
                    CnNewsBadge::Important => p.warning,
                    _ => p.accent,
                };
                line = line.push(text(format!("[{tag}]")).size(FONT_SM).color(tag_color));
            }
            line = line.push(text(&item.title).size(FONT_SM).color(p.text_primary));

            rows_col = rows_col.push(
                button(line)
                    .padding(Padding::from([6.0, 10.0]))
                    .width(Length::Fill)
                    .style(focusable_ghost_button(p, row_focused, false, RADIUS_SM))
                    .on_press(UiMessage::OpenExternalUrl(item.link_url.clone())),
            );
        }
    }

    let news_card = container(
        column![
            tab_bar,
            horizontal_rule(1).style(move |_| rule::Style {
                color: p.border_subtle,
                width: 1,
                radius: 0.0.into(),
                fill_mode: rule::FillMode::Full,
            }),
            scrollable(rows_col).height(Length::Fill),
        ]
        .spacing(8)
        .height(Length::Fill),
    )
    .padding(12.0)
    .width(Length::Fill)
    .height(Length::Fill)
    .style(translucent_panel_style(p, RADIUS_LG));

    column![portal_row, banner_visual, news_card]
        .spacing(10)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn view_system_stat_tab<'a>(
    props: &DashboardUpperProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let selected_route = props
        .routes
        .iter()
        .find(|r| r.effective_area_id() == props.selected_area_id);
    let current_dc_name = selected_route
        .map(|r| r.name.as_str())
        .unwrap_or("豆豆柴");

    let mut area_tabs = row![].spacing(8).align_y(Alignment::Center);
    if !props.routes.is_empty() {
        for (idx, route) in props.routes.iter().enumerate() {
            let dot_color = if route.is_open { p.accent } else { p.danger };
            let is_selected_dc = route.effective_area_id() == props.selected_area_id;
            let focused = props.focus == FocusId::WorldAreaTab(idx);

            area_tabs = area_tabs.push(
                button(
                    row![
                        status_dot(dot_color),
                        text(&route.name).size(FONT_BODY),
                        if is_selected_dc {
                            text("✓").size(FONT_SM).color(p.accent_active)
                        } else {
                            text("")
                        },
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding(Padding::from([8.0, 14.0]))
                .style(focusable_ghost_button(p, focused, is_selected_dc, RADIUS_MD))
                .on_press(UiMessage::SelectDataCenter(
                    route.effective_area_id().to_string(),
                )),
            );
        }
    } else {
        for (idx, grp) in props.world_groups.iter().enumerate() {
            let any_open = grp.worlds.iter().any(|w| w.running);
            let dot_color = if any_open { p.accent } else { p.danger };
            let selected = idx == props.active_world_area_idx;
            let focused = props.focus == FocusId::WorldAreaTab(idx);
            area_tabs = area_tabs.push(
                button(
                    row![status_dot(dot_color), text(&grp.area_name).size(FONT_BODY)]
                        .spacing(6)
                        .align_y(Alignment::Center),
                )
                .padding(Padding::from([8.0, 14.0]))
                .style(focusable_ghost_button(p, focused, selected, RADIUS_MD))
                .on_press(UiMessage::SelectWorldAreaTab(idx)),
            );
        }
    }

    let mut worlds_col = column![].spacing(6);
    let matched_group = props
        .world_groups
        .iter()
        .find(|g| g.area_name == current_dc_name)
        .or_else(|| props.world_groups.get(props.active_world_area_idx));

    if let Some(active_grp) = matched_group {
        for w in &active_grp.worlds {
            let dot_c = if w.running { p.accent } else { p.danger };
            let tier_c = if w.is_new_preferred || w.is_preferred {
                p.accent_active
            } else {
                p.text_muted
            };
            let create_label = if !w.running {
                "维护中"
            } else if w.can_create_char {
                "可建角"
            } else {
                "限制建角"
            };
            let create_c = if w.running && w.can_create_char {
                p.accent
            } else {
                p.text_muted
            };

            let w_row = container(
                row![
                    status_dot(dot_c),
                    text(&w.name).size(FONT_BODY).color(p.text_primary),
                    horizontal_space(),
                    container(text(w.tier_label()).size(FONT_XS).color(tier_c))
                        .padding(Padding::from([2.0, 8.0]))
                        .style(move |_| container::Style {
                            background: Some(Background::Color(
                                if w.is_new_preferred || w.is_preferred {
                                    p.accent_soft_bg
                                } else {
                                    p.bg_app
                                },
                            )),
                            border: Border {
                                color: Color::TRANSPARENT,
                                width: 0.0,
                                radius: RADIUS_PILL.into(),
                            },
                            ..Default::default()
                        }),
                    text(create_label)
                        .size(FONT_XS)
                        .color(create_c)
                        .width(Length::Fixed(56.0)),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([8.0, 12.0]))
            .style(move |_| container::Style {
                background: Some(Background::Color(p.bg_surface_alt)),
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: RADIUS_SM.into(),
                },
                ..Default::default()
            });
            worlds_col = worlds_col.push(w_row);
        }
    } else {
        for r in props.routes {
            let dot_c = if r.is_open { p.accent } else { p.danger };
            worlds_col = worlds_col.push(
                container(
                    row![
                        status_dot(dot_c),
                        text(&r.name).size(FONT_BODY).color(p.text_primary),
                        horizontal_space(),
                        text(&r.status_label).size(FONT_SM).color(p.text_secondary),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .padding(Padding::from([10.0, 12.0])),
            );
        }
    }

    container(
        column![
            row![
                text("全区全服状态与进入大区").size(FONT_LG).color(p.text_primary),
                horizontal_space(),
                container(
                    text(format!("当前进入大区：{current_dc_name}"))
                        .size(FONT_XS)
                        .color(p.accent_active),
                )
                .padding(Padding::from([4.0, 10.0]))
                .style(move |_| container::Style {
                    background: Some(Background::Color(p.accent_soft_bg)),
                    border: Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: RADIUS_PILL.into(),
                    },
                    ..Default::default()
                }),
            ]
            .align_y(Alignment::Center),
            area_tabs,
            horizontal_rule(1).style(move |_| rule::Style {
                color: p.border_subtle,
                width: 1,
                radius: 0.0.into(),
                fill_mode: rule::FillMode::Full,
            }),
            scrollable(worlds_col).height(Length::Fill),
        ]
        .spacing(10)
        .height(Length::Fill),
    )
    .padding(16.0)
    .width(Length::Fill)
    .height(Length::Fill)
    .style(translucent_panel_style(p, RADIUS_LG))
    .into()
}

fn view_pref_tab<'a>(
    props: &DashboardUpperProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let busy = props.verify_or_patch_busy;
    let verify_row = row![
        button(
            column![
                text("2 秒快速完整性校验").size(FONT_BODY),
                text("比对元数据索引，秒级排查异常缺失")
                    .size(FONT_XS)
                    .color(p.text_secondary),
            ]
            .spacing(3),
        )
        .padding(Padding::from([12.0, 16.0]))
        .width(Length::FillPortion(1))
        .style(focusable_outline_button(
            p,
            props.focus == FocusId::SettingsFastVerify,
            RADIUS_MD,
        ))
        .on_press_maybe((!busy).then_some(UiMessage::StartVerify {
            deep_and_repair: false,
        })),
        button(
            column![
                text("深度全量校验与单文件修复").size(FONT_BODY),
                text("逐字节重算 MD5 并自动拉取受损文件")
                    .size(FONT_XS)
                    .color(p.text_secondary),
            ]
            .spacing(3),
        )
        .padding(Padding::from([12.0, 16.0]))
        .width(Length::FillPortion(1))
        .style(focusable_outline_button(
            p,
            props.focus == FocusId::SettingsDeepRepair,
            RADIUS_MD,
        ))
        .on_press_maybe((!busy).then_some(UiMessage::StartVerify {
            deep_and_repair: true,
        })),
    ]
    .spacing(12);

    let theme_label = if p.is_dark {
        "当前外观：掌机深色模式（点击切换为官方浅灰白风格）"
    } else {
        "当前外观：官方浅灰白风格（点击切换为掌机深色模式）"
    };
    let theme_btn = button(text(theme_label).size(FONT_BODY))
        .padding(Padding::from([12.0, 16.0]))
        .width(Length::Fill)
        .style(focusable_outline_button(
            p,
            props.focus == FocusId::SettingsToggleTheme,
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
                    props.focus == FocusId::SettingsSecondaryLink(idx),
                    RADIUS_SM,
                ))
                .on_press(UiMessage::OpenExternalUrl(url.to_string())),
        );
    }

    let mut col = column![
        row![
            text("设置与客户端维护").size(FONT_LG).color(p.text_primary),
            horizontal_space(),
            text(props.version_label).size(FONT_XS).color(p.text_muted),
        ]
        .align_y(Alignment::Center),
        text(props.storage_summary).size(FONT_XS).color(p.text_muted),
        horizontal_rule(1).style(move |_| rule::Style {
            color: p.border_subtle,
            width: 1,
            radius: 0.0.into(),
            fill_mode: rule::FillMode::Full,
        }),
        text("客户端校验与修复").size(FONT_SM).color(p.text_secondary),
        verify_row,
    ]
    .spacing(10);

    if let Some(err) = props.error_banner.filter(|s| !s.is_empty()) {
        col = col.push(
            container(text(err).size(FONT_XS).color(p.danger))
                .padding(Padding::from([8.0, 12.0]))
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(p.danger_soft_bg)),
                    border: Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: RADIUS_SM.into(),
                    },
                    ..Default::default()
                }),
        );
    } else if !props.verify_banner.is_empty() {
        col = col.push(
            container(text(props.verify_banner).size(FONT_SM).color(p.accent_active))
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

    col = col
        .push(text("界面外观").size(FONT_SM).color(p.text_secondary))
        .push(theme_btn)
        .push(text("更多官方服务").size(FONT_SM).color(p.text_secondary))
        .push(sec_links);

    container(scrollable(col).height(Length::Fill))
        .padding(16.0)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(translucent_panel_style(p, RADIUS_LG))
        .into()
}
