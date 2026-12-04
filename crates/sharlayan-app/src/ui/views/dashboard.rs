//! 3-Tab Main Dashboard Upper Content (`ui/views/dashboard.rs`):
//! - Tab 0 (`DashboardTab::News`): Figma Bento Layout (`61:3386` / `95:1113` / `95:1268`) with
//!   Mica-to-Opaque hover elevation (`Carousel` + `3×2 Quick link` + `News / Topic list` with
//!   Right Stick controls and overhanging `RightStickerHoverTag`)
//! - Tab 1 (`DashboardTab::SystemStat`): Live World Status & Data Center inspection
//! - Tab 2 (`DashboardTab::Pref`): Client Integrity Verify / Repair, Theme toggle, Official Services & Account Logout

use iced::mouse;
use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, image, mouse_area, row, rule,
    scrollable, stack, text, vertical_space,
};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length, Padding};
use sharlayan_cn::news::{
    CnAreaWorldGroup, CnBannerItem, CnNewsItem, CnNewsTagKind, BENTO_QUICK_LINKS,
    SECONDARY_PORTAL_LINKS,
};
use sharlayan_core::region::DataCenterRoute;

use crate::ui::focus::{DashboardTab, FocusId};
use crate::ui::qr_render::BentoMicaTints;
use crate::ui::theme::{
    bento_card_style, card_style, figma_controller_prompt_button_style, focusable_ghost_button,
    focusable_outline_button, with_focus_outline, PaletteTokens, FONT_BODY, FONT_LG, FONT_NEWS,
    FONT_SM, FONT_XS, RADIUS_LG, RADIUS_MD, RADIUS_PILL, RADIUS_SM,
};
use crate::ui::views::{status_dot, svg_icon, SvgIcon, UiMessage};

pub struct DashboardUpperProps<'a> {
    pub palette: PaletteTokens,
    pub focus: FocusId,
    pub active_tab: DashboardTab,
    pub version_label: &'a str,
    pub binary_version_label: &'a str,
    pub mica_tints: Option<BentoMicaTints>,

    // Tab 0: Bento News
    pub banners: &'a [CnBannerItem],
    pub active_banner_idx: usize,
    pub active_banner_image: Option<&'a image::Handle>,
    pub news_items: &'a [CnNewsItem],
    pub topic_items: &'a [CnNewsItem],
    pub selected_news_idx: usize,

    // Tab 1: SystemStat
    pub routes: &'a [DataCenterRoute],
    pub selected_area_id: &'a str,
    pub world_groups: &'a [CnAreaWorldGroup],
    pub active_world_area_idx: usize,

    // Tab 2: Pref & Logout
    pub is_logged_in: bool,
    pub account_masked: &'a str,
    pub storage_summary: &'a str,
    pub verify_banner: &'a str,
    pub verify_or_patch_busy: bool,
    pub error_banner: Option<&'a str>,
}

pub fn view_upper_content<'a>(props: DashboardUpperProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;
    match props.active_tab {
        DashboardTab::News => view_bento_news_tab(&props, p),
        DashboardTab::SystemStat => wrap_legacy_upper_tab(view_system_stat_tab(&props, p)),
        DashboardTab::Pref => wrap_legacy_upper_tab(view_pref_tab(&props, p)),
    }
}

fn wrap_legacy_upper_tab<'a>(tab_body: Element<'a, UiMessage>) -> Element<'a, UiMessage> {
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
        top: 12.0,
        right: 16.0,
        bottom: 4.0,
        left: 8.0,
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

// ============================================================================
// Tab 0: Bento News Page (`61:3386`, `95:1113`, `95:1268`)
// ============================================================================

const QUICK_LINK_ICONS: [SvgIcon; 6] = [
    SvgIcon::GlobalLine,
    SvgIcon::Wallet3Line,
    SvgIcon::Store2Line,
    SvgIcon::CustomerService2Line,
    SvgIcon::PlantLine,
    SvgIcon::MedalLine,
];

fn view_bento_news_tab<'a>(
    props: &DashboardUpperProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let left_col = column![
        view_carousel_bento(props, p),
        view_quick_links_bento(props, p),
    ]
    .spacing(8.0)
    .width(Length::Fixed(340.0))
    .height(Length::Fixed(456.0));

    let right_news = view_news_list_bento(props, p);

    container(
        row![left_col, right_news, horizontal_space()]
            .spacing(8.0)
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .padding(Padding {
        top: 8.0,
        right: 8.0,
        bottom: 0.0,
        left: 8.0,
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn view_carousel_bento<'a>(
    props: &DashboardUpperProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let hovered = props.focus == FocusId::NewsCarousel;
    let current_banner = props.banners.get(props.active_banner_idx);

    let image_slot: Element<'a, UiMessage> = if let Some(handle) = props.active_banner_image {
        image(handle.clone())
            .width(Length::Fixed(340.0))
            .height(Length::Fixed(133.0))
            .content_fit(ContentFit::Fill)
            .filter_method(image::FilterMethod::Linear)
            .into()
    } else if let Some(b) = current_banner {
        container(
            text(truncate_visual_units(&b.title, 34))
                .size(FONT_SM)
                .color(p.text_secondary),
        )
        .width(Length::Fixed(340.0))
        .height(Length::Fixed(133.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    } else {
        container(
            text("正在同步活动横幅...")
                .size(FONT_XS)
                .color(p.text_muted),
        )
        .width(Length::Fixed(340.0))
        .height(Length::Fixed(133.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    };

    let banner_count = props.banners.len().max(1);
    let mut dots = row![].spacing(2.0).align_y(Alignment::Center);
    for idx in 0..banner_count {
        let dot_color = if idx == props.active_banner_idx {
            p.accent
        } else {
            Color::from_rgba(148.0 / 255.0, 163.0 / 255.0, 184.0 / 255.0, 0.50)
        };
        dots = dots.push(svg_icon(SvgIcon::PageDiamond, 5.7, 5.7, Some(dot_color)));
    }

    let mut right_indicators = row![].spacing(7.0).align_y(Alignment::Center);
    if hovered {
        let rstick_icon = container(svg_icon(
            SvgIcon::ControllerStickRHorizontal,
            14.5,
            12.0,
            Some(Color::from_rgb(148.0 / 255.0, 163.0 / 255.0, 184.0 / 255.0)),
        ))
        .width(Length::Fixed(16.0))
        .height(Length::Fixed(16.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);
        right_indicators = right_indicators.push(rstick_icon);
    }
    right_indicators = right_indicators.push(dots);

    let title_budget = if hovered { 36 } else { 40 };
    let title_str = current_banner
        .map(|b| truncate_visual_units(&b.title, title_budget))
        .unwrap_or_else(|| "官方活动资讯".to_string());

    let footer = container(
        row![
            text(title_str).size(FONT_XS).color(p.text_secondary),
            horizontal_space(),
            right_indicators,
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .padding(Padding {
        top: 0.0,
        right: 8.0,
        bottom: 0.0,
        left: 7.0,
    })
    .width(Length::Fixed(340.0))
    .height(Length::Fixed(27.0))
    .align_y(Alignment::Center);

    let card = container(column![image_slot, footer].spacing(0.0))
        .width(Length::Fixed(340.0))
        .height(Length::Fixed(160.0))
        .style(bento_card_style(
            p,
            props.mica_tints.map(|m| m.carousel),
            hovered,
            RADIUS_MD,
        ));

    mouse_area(card)
        .on_enter(UiMessage::HoverNewsCarousel)
        .on_press(UiMessage::OpenActiveBanner)
        .on_scroll(|delta| {
            let d = match delta {
                mouse::ScrollDelta::Lines { x, y } | mouse::ScrollDelta::Pixels { x, y } => {
                    if x.abs() > y.abs() { x } else { -y }
                }
            };
            if d > 0.0 {
                UiMessage::NextBanner
            } else {
                UiMessage::PrevBanner
            }
        })
        .interaction(mouse::Interaction::Pointer)
        .into()
}

fn view_quick_links_bento<'a>(
    props: &DashboardUpperProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let card_elevated = matches!(props.focus, FocusId::NewsQuickLink(_));

    let build_row = |row_idx: usize| -> Element<'a, UiMessage> {
        let mut r = row![].width(Length::Fill).height(Length::Fixed(96.0));
        for col_idx in 0..3 {
            let idx = row_idx * 3 + col_idx;
            let (label, url) = BENTO_QUICK_LINKS
                .get(idx)
                .copied()
                .unwrap_or(("官方网站", "https://ff.web.sdo.com/"));
            let icon = QUICK_LINK_ICONS
                .get(idx)
                .copied()
                .unwrap_or(SvgIcon::GlobalLine);
            let item_focused = props.focus == FocusId::NewsQuickLink(idx);

            let btn = button(
                column![
                    svg_icon(icon, 32.0, 32.0, Some(p.accent)),
                    text(label).size(FONT_XS).color(p.text_primary),
                ]
                .spacing(7.0)
                .align_x(Alignment::Center),
            )
            .padding(Padding::from([6.0, 10.0]))
            .style(figma_controller_prompt_button_style(p))
            .on_press(UiMessage::OpenExternalUrl(url.to_string()));

            let outlined = with_focus_outline(btn, p, item_focused, 6.0);
            let cell = mouse_area(
                container(outlined)
                    .width(Length::FillPortion(1))
                    .height(Length::Fill)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .on_enter(UiMessage::HoverQuickLink(idx))
            .interaction(mouse::Interaction::Pointer);

            r = r.push(cell);
        }
        r.into()
    };

    let grid = container(column![build_row(0), build_row(1)].spacing(0.0))
        .padding(Padding {
            top: 25.0,
            right: 16.0,
            bottom: 0.0,
            left: 16.0,
        })
        .width(Length::Fill);

    let divider = container(
        horizontal_rule(1).style(move |_| rule::Style {
            color: p.border_subtle,
            width: 1,
            radius: 0.0.into(),
            fill_mode: rule::FillMode::Full,
        }),
    )
    .padding(Padding::from([0.0, 16.0]))
    .width(Length::Fill);

    let version_row = container(
        row![
            text("游戏二进制版本").size(FONT_XS).color(p.text_secondary),
            horizontal_space(),
            text(props.binary_version_label)
                .size(FONT_XS)
                .color(p.text_muted),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .padding(Padding {
        top: 0.0,
        right: 16.0,
        bottom: 16.0,
        left: 16.0,
    })
    .width(Length::Fill);

    let card = container(
        column![grid, vertical_space(), divider, version_row]
            .spacing(14.0)
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fixed(340.0))
    .height(Length::Fixed(288.0))
    .style(bento_card_style(
        p,
        props.mica_tints.map(|m| m.quick_links),
        card_elevated,
        RADIUS_MD,
    ));

    mouse_area(card)
        .on_enter(UiMessage::HoverQuickLinkCard)
        .into()
}

fn view_news_list_bento<'a>(
    props: &DashboardUpperProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let hovered = props.focus == FocusId::NewsList;

    // Layer 0: `400 × 456` Bento surface inside a `416 × 456` frame (`16px` right overhang room for
    // `RightStickerHoverTag` at `x = 742..772px`). Layer 0 is unclipped in `iced` so the elevated
    // `14px` drop shadow renders cleanly on all 4 sides!
    let bg_layer = row![
        container(text(""))
            .width(Length::Fixed(400.0))
            .height(Length::Fixed(456.0))
            .style(bento_card_style(
                p,
                props.mica_tints.map(|m| m.news_list),
                hovered,
                RADIUS_MD,
            )),
        horizontal_space(),
    ]
    .width(Length::Fixed(416.0))
    .height(Length::Fixed(456.0));

    let news_slice = &props.news_items[..props.news_items.len().min(7)];
    let topic_slice = &props.topic_items[..props.topic_items.len().min(4)];

    let mut news_rows = column![].spacing(8.0).width(Length::Fixed(400.0));
    if news_slice.is_empty() {
        news_rows = news_rows.push(
            text("正在同步新闻公告...")
                .size(FONT_XS)
                .color(p.text_muted),
        );
    } else {
        for (idx, item) in news_slice.iter().enumerate() {
            let selected = hovered && props.selected_news_idx == idx;
            news_rows = news_rows.push(view_news_line_row(p, item, idx, selected));
        }
    }

    let mut topic_rows = column![].spacing(8.0).width(Length::Fixed(400.0));
    if topic_slice.is_empty() {
        topic_rows = topic_rows.push(
            text("正在同步活动话题...")
                .size(FONT_XS)
                .color(p.text_muted),
        );
    } else {
        let base_idx = news_slice.len();
        for (offset, item) in topic_slice.iter().enumerate() {
            let linear_idx = base_idx + offset;
            let selected = hovered && props.selected_news_idx == linear_idx;
            topic_rows = topic_rows.push(view_news_line_row(p, item, linear_idx, selected));
        }
    }

    let fg_content = container(
        column![
            view_news_section_header(p, "N E W S"),
            news_rows,
            view_news_section_header(p, "T O P I C"),
            topic_rows,
        ]
        .spacing(18.0)
        .width(Length::Fixed(400.0)),
    )
    .padding(Padding {
        top: 16.0,
        right: 0.0,
        bottom: 14.0,
        left: 16.0,
    })
    .width(Length::Fixed(416.0))
    .height(Length::Fixed(456.0));

    mouse_area(
        stack![bg_layer, fg_content]
            .width(Length::Fixed(416.0))
            .height(Length::Fixed(456.0)),
    )
    .on_scroll(|delta| {
        let y = match delta {
            mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. } => y,
        };
        if y < 0.0 {
            UiMessage::StepSelectedNews(1)
        } else {
            UiMessage::StepSelectedNews(-1)
        }
    })
    .into()
}

fn view_news_section_header<'a>(
    p: PaletteTokens,
    spaced_label: &'static str,
) -> Element<'a, UiMessage> {
    row![
        text(spaced_label).size(FONT_BODY).color(p.text_secondary),
        horizontal_rule(1).style(move |_| rule::Style {
            color: p.border_subtle,
            width: 1,
            radius: 0.0.into(),
            fill_mode: rule::FillMode::Full,
        }),
    ]
    .spacing(16.0)
    .width(Length::Fixed(370.0))
    .align_y(Alignment::Center)
    .into()
}

fn resolve_news_tag_svg(item: &CnNewsItem) -> Option<(SvgIcon, f32)> {
    match (item.tag_kind, item.is_important) {
        (CnNewsTagKind::Maintenance, false) => Some((SvgIcon::TagMaint, 28.5)),
        (CnNewsTagKind::Fault, false) => Some((SvgIcon::TagIssue, 28.5)),
        (CnNewsTagKind::Resolved, false) => Some((SvgIcon::TagFix, 28.5)),
        (CnNewsTagKind::None, true) => Some((SvgIcon::TagImp, 28.5)),
        (CnNewsTagKind::Maintenance, true) => Some((SvgIcon::TagMaintImp, 39.0)),
        (CnNewsTagKind::Fault, true) => Some((SvgIcon::TagIssueImp, 39.0)),
        (CnNewsTagKind::Resolved, true) => Some((SvgIcon::TagFixImp, 39.0)),
        (CnNewsTagKind::None, false) => None,
    }
}

fn view_news_line_row<'a>(
    p: PaletteTokens,
    item: &'a CnNewsItem,
    linear_idx: usize,
    selected_with_tag: bool,
) -> Element<'a, UiMessage> {
    let date_or_new: Element<'a, UiMessage> = if item.is_new {
        svg_icon(SvgIcon::NewsNewBadge, 45.0, 19.0, None)
    } else {
        container(text(&item.date_mm_dd).size(FONT_XS).color(p.text_secondary))
            .width(Length::Fixed(45.0))
            .height(Length::Fixed(19.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
    };

    let tag_opt = resolve_news_tag_svg(item);
    let tag_w = tag_opt.map(|(_, w)| w + 4.0).unwrap_or(0.0);
    // Keep exact `370px` text boundary (`372..742px`) so `RightStickerHoverTag` (`30×17`) sits
    // cleanly at `x = 742..772px` (`16px` right overhang past the `756px` card edge!).
    let avail_title_px = 321.0 - tag_w - if selected_with_tag { 6.0 } else { 0.0 };
    let max_units = ((avail_title_px / 7.1).floor() as usize).max(12);
    let title_trunc = truncate_visual_units(&item.title, max_units);

    let title_color = if selected_with_tag {
        p.accent_active
    } else {
        p.text_primary
    };

    let mut body_row = row![].spacing(4.0).align_y(Alignment::Center);
    if let Some((icon, w)) = tag_opt {
        body_row = body_row.push(svg_icon(icon, w, 16.0, None));
    }
    body_row = body_row.push(text(title_trunc).size(FONT_NEWS).color(title_color));

    let main_370 = row![
        date_or_new,
        container(body_row)
            .width(Length::Fixed(321.0))
            .height(Length::Fixed(19.0))
            .align_y(Alignment::Center),
    ]
    .spacing(4.0)
    .width(Length::Fixed(370.0))
    .height(Length::Fixed(19.0))
    .align_y(Alignment::Center);

    let full_row: Element<'a, UiMessage> = if selected_with_tag {
        row![
            main_370,
            svg_icon(SvgIcon::RightStickHoverTag, 30.0, 17.0, None),
        ]
        .spacing(0.0)
        .width(Length::Fixed(400.0))
        .height(Length::Fixed(19.0))
        .align_y(Alignment::Center)
        .into()
    } else {
        container(main_370)
            .width(Length::Fixed(400.0))
            .height(Length::Fixed(19.0))
            .align_y(Alignment::Center)
            .into()
    };

    mouse_area(full_row)
        .on_enter(UiMessage::HoverNewsRow(linear_idx))
        .on_press(UiMessage::OpenExternalUrl(item.link_url.clone()))
        .interaction(mouse::Interaction::Pointer)
        .into()
}

/// Truncates single-line CJK/ASCII strings cleanly by visual halfwidth units (`CJK = 2`, `ASCII = 1`).
fn truncate_visual_units(s: &str, max_units: usize) -> String {
    let total: usize = s
        .chars()
        .map(|c| if c.is_ascii() { 1 } else { 2 })
        .sum();
    if total <= max_units {
        return s.to_string();
    }
    let keep_budget = max_units.saturating_sub(2);
    let mut acc = 0usize;
    let mut out = String::new();
    for ch in s.chars() {
        let w = if ch.is_ascii() { 1 } else { 2 };
        if acc + w > keep_budget {
            break;
        }
        acc += w;
        out.push(ch);
    }
    out.push('…');
    out
}

// ============================================================================
// Tab 1: SystemStat (`view_system_stat_tab`)
// ============================================================================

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

// ============================================================================
// Tab 2: Pref & Account Logout (`view_pref_tab`)
// ============================================================================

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
        .padding(Padding::from([10.0, 14.0]))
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
        .padding(Padding::from([10.0, 14.0]))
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
    let theme_btn = button(text(theme_label).size(FONT_SM))
        .padding(Padding::from([10.0, 14.0]))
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
                .padding(Padding::from([8.0, 12.0]))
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
    .spacing(8);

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

    if props.is_logged_in {
        let logout_btn = button(
            row![
                svg_icon(SvgIcon::LogoutBoxRLine, 16.0, 16.0, Some(p.danger)),
                text(format!("退出当前通行证登录（{}）", props.account_masked))
                    .size(FONT_SM)
                    .color(p.danger),
            ]
            .spacing(8.0)
            .align_y(Alignment::Center),
        )
        .padding(Padding::from([9.0, 14.0]))
        .width(Length::Fill)
        .style(focusable_outline_button(
            p,
            props.focus == FocusId::SettingsLogout,
            RADIUS_MD,
        ))
        .on_press(UiMessage::ConfirmLogout);

        col = col
            .push(text("通行证会话").size(FONT_SM).color(p.text_secondary))
            .push(logout_btn);
    }

    container(scrollable(col).height(Length::Fill))
        .padding(16.0)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(translucent_panel_style(p, RADIUS_LG))
        .into()
}
