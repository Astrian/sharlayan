//! Main Logged-in Screen: Top Navigation Bar + 58:42 Upper Split (Official News & Live World Status).

use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, image, row, rule, scrollable,
    text,
};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length, Padding};
use sharlayan_cn::news::{
    CnAreaWorldGroup, CnBannerItem, CnNewsBadge, CnNewsItem, PRIMARY_PORTAL_LINKS,
};
use sharlayan_core::region::DataCenterRoute;

use crate::ui::focus::FocusId;
use crate::ui::theme::{
    bar_surface_style, card_style, focusable_ghost_button, focusable_outline_button,
    PaletteTokens, FOCUS_RING_WIDTH, FONT_BODY, FONT_MD, FONT_SM, FONT_XS, RADIUS_LG, RADIUS_MD,
    RADIUS_PILL, RADIUS_SM, TOP_BAR_HEIGHT,
};
use crate::ui::views::{controller_badge, status_dot, UiMessage};

pub struct DashboardUpperProps<'a> {
    pub palette: PaletteTokens,
    pub focus: FocusId,

    // Left: Banners + News/Topics
    pub banners: &'a [CnBannerItem],
    pub active_banner_idx: usize,
    pub active_banner_image: Option<&'a image::Handle>,
    pub active_news_tab: usize, // 0 = NEWS, 1 = TOPICS
    pub news_items: &'a [CnNewsItem],
    pub topic_items: &'a [CnNewsItem],

    // Right: Data Center overview + Per-World details
    pub routes: &'a [DataCenterRoute],
    pub world_groups: &'a [CnAreaWorldGroup],
    pub active_world_area_idx: usize,
}

pub fn view_top_bar<'a>(
    p: PaletteTokens,
    focus: FocusId,
    version_label: &'a str,
) -> Element<'a, UiMessage> {
    let brand = row![
        container(text("XIV").size(FONT_SM).color(Color::WHITE))
            .padding(Padding::from([5.0, 9.0]))
            .style(move |_| container::Style {
                background: Some(Background::Color(p.accent)),
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: RADIUS_SM.into(),
                },
                ..Default::default()
            }),
        column![
            text("最终幻想 XIV").size(FONT_MD).color(p.text_primary),
            text(version_label).size(FONT_XS).color(p.text_muted),
        ]
        .spacing(1),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let mut nav_links = row![].spacing(8).align_y(Alignment::Center);
    for (idx, &(label, url)) in PRIMARY_PORTAL_LINKS.iter().enumerate() {
        let focused = focus == FocusId::TopPortal(idx);
        nav_links = nav_links.push(
            button(text(label).size(FONT_BODY))
                .padding(Padding::from([8.0, 14.0]))
                .style(focusable_ghost_button(p, focused, false, RADIUS_SM))
                .on_press(UiMessage::OpenExternalUrl(url.to_string())),
        );
    }

    let settings_focused = focus == FocusId::TopSettings;
    let settings_btn = button(
        row![
            controller_badge(p, "≡", false),
            text("设置与校验").size(FONT_SM),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .padding(Padding::from([8.0, 14.0]))
    .style(focusable_outline_button(p, settings_focused, RADIUS_SM))
    .on_press(UiMessage::ToggleSettingsModal);

    container(
        row![
            brand,
            horizontal_space().width(24.0),
            nav_links,
            horizontal_space(),
            settings_btn,
        ]
        .align_y(Alignment::Center)
        .height(Length::Fill),
    )
    .padding(Padding::from([0.0, 22.0]))
    .width(Length::Fill)
    .height(Length::Fixed(TOP_BAR_HEIGHT))
    .style(bar_surface_style(p, false))
    .into()
}

pub fn view_upper_content<'a>(props: DashboardUpperProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;
    let left_col = view_news_column(&props, p);
    let right_col = view_world_status_column(&props, p);

    container(
        row![left_col, right_col]
            .spacing(18)
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .padding(Padding {
        top: 16.0,
        right: 20.0,
        bottom: 16.0,
        left: 20.0,
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn view_news_column<'a>(
    props: &DashboardUpperProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let banner_focused = props.focus == FocusId::BannerCard;
    let current_banner = props.banners.get(props.active_banner_idx);

    let banner_visual: Element<'a, UiMessage> = if let Some(b) = current_banner {
        let inner: Element<'a, UiMessage> = if let Some(img_handle) = props.active_banner_image {
            container(
                image(img_handle.clone())
                    .width(Length::Fill)
                    .height(Length::Fixed(136.0))
                    .content_fit(ContentFit::Contain),
            )
            .width(Length::Fill)
            .height(Length::Fixed(136.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgb8(15, 23, 42))),
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: Padding {
                        top: RADIUS_MD,
                        right: RADIUS_MD,
                        bottom: 0.0,
                        left: 0.0,
                    }
                    .top
                    .into(),
                },
                ..Default::default()
            })
            .into()
        } else {
            container(
                text(&b.title)
                    .size(FONT_MD)
                    .color(p.text_primary),
            )
            .width(Length::Fill)
            .height(Length::Fixed(136.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        };

        let footer = container(
            row![
                text(&b.title).size(FONT_SM).color(p.text_primary),
                horizontal_space(),
                text(format!(
                    "{}/{}  [LB/RB]",
                    props.active_banner_idx + 1,
                    props.banners.len().max(1)
                ))
                .size(FONT_XS)
                .color(p.text_muted),
            ]
            .align_y(Alignment::Center),
        )
        .padding(Padding::from([6.0, 14.0]))
        .width(Length::Fill);

        button(column![inner, footer].spacing(0))
            .padding(0.0)
            .width(Length::Fill)
            .style(move |_theme, _status| button::Style {
                background: Some(Background::Color(p.bg_surface)),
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
        .height(Length::Fixed(154.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(card_style(p, RADIUS_MD))
        .into()
    };

    // News / Topics card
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
            container(text("暂无资讯条目").size(FONT_SM).color(p.text_muted))
                .padding(16.0),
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
    .style(card_style(p, RADIUS_LG));

    column![banner_visual, news_card]
        .spacing(12)
        .width(Length::FillPortion(58))
        .height(Length::Fill)
        .into()
}

fn view_world_status_column<'a>(
    props: &DashboardUpperProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let mut area_tabs = row![].spacing(6).align_y(Alignment::Center);
    for (idx, grp) in props.world_groups.iter().enumerate() {
        let dc_open = props
            .routes
            .iter()
            .find(|r| r.name == grp.area_name)
            .map(|r| r.is_open)
            .unwrap_or_else(|| grp.worlds.iter().any(|w| w.running));
        let dot_color = if dc_open { p.accent } else { p.danger };
        let selected = idx == props.active_world_area_idx;
        let focused = props.focus == FocusId::WorldAreaTab(idx);

        area_tabs = area_tabs.push(
            button(
                row![
                    status_dot(dot_color),
                    text(&grp.area_name).size(FONT_SM),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([7.0, 10.0]))
            .style(focusable_ghost_button(p, focused, selected, RADIUS_SM))
            .on_press(UiMessage::SelectWorldAreaTab(idx)),
        );
    }

    let mut worlds_col = column![].spacing(6);
    if let Some(active_grp) = props.world_groups.get(props.active_world_area_idx) {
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
        // Fallback when `getServerStatus` hasn't resolved yet: show the 4 Data Center routes!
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
                text("全区全服实时状态").size(FONT_MD).color(p.text_primary),
                horizontal_space(),
                text("实时直连").size(FONT_XS).color(p.accent),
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
    .width(Length::FillPortion(42))
    .height(Length::Fill)
    .style(card_style(p, RADIUS_LG))
    .into()
}
