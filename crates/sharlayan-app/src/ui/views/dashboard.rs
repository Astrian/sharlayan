//! 3-Tab Main Dashboard Upper Content (`ui/views/dashboard.rs`):
//! - Tab 0 (`DashboardTab::News`): Figma Bento Layout (`61:3386` normal / `145:1807` with `Progress bento`
//!   + `400 × 328` Right-Stick scrollable `News list` and overhanging `RightStickerHoverTag`)
//! - Tab 1 (`DashboardTab::SystemStat`): Surge-inspired `944 × 456` 4-DC × 8-column `World tile` matrix
//!   (`149:3098` / `164:4565`, mapping `runing`, `isout`, `isint`, `iscreate`, and `优待`/`特别优待`)
//! - Tab 2 (`DashboardTab::Pref`): Delegated to [`crate::ui::views::preferences::view_preferences_tab`]

use iced::mouse;
use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, image, mouse_area, row, rule,
    scrollable, stack, text, vertical_space,
};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length, Padding};
use sharlayan_cn::news::{
    CnAreaWorldGroup, CnBannerItem, CnNewsItem, CnNewsTagKind, CnWorldStatus, BENTO_QUICK_LINKS,
};
use sharlayan_core::config::ControllerPromptStyle;
use sharlayan_core::region::DataCenterRoute;

use crate::ui::focus::{DashboardTab, FocusId};
use crate::ui::mica::{
    compute_bento_news_top_margin, mica_bento_card, mica_bento_card_with_overhang,
    mica_carousel_card, DashboardMicaSet,
};
use crate::ui::theme::{
    figma_controller_prompt_button_style, with_focus_outline, PaletteTokens, FONT_BODY, FONT_LG,
    FONT_NEWS, FONT_SM, FONT_XS, RADIUS_MD, RADIUS_PILL,
};
use crate::ui::views::preferences::{view_preferences_tab, PreferencesTabProps};
use crate::ui::views::{
    svg_icon, ControllerGlyphSet, ProgressBentoState, SvgIcon, UiMessage,
};

pub const NEWS_COMPACT_SCROLL_ID: &str = "sharlayan-news-compact-scroll";

pub struct DashboardUpperProps<'a> {
    pub palette: PaletteTokens,
    pub controller_style: ControllerPromptStyle,
    pub focus: FocusId,
    pub active_tab: DashboardTab,
    pub binary_version_label: &'a str,
    pub mica_set: Option<&'a DashboardMicaSet>,
    pub upper_panel_size: (f32, f32),

    // Tab 0: Bento News + Progress Bento
    pub banners: &'a [CnBannerItem],
    pub active_banner_idx: usize,
    pub active_banner_image: Option<&'a image::Handle>,
    pub news_items: &'a [CnNewsItem],
    pub topic_items: &'a [CnNewsItem],
    pub selected_news_idx: usize,
    pub progress_bento: &'a ProgressBentoState,

    // Tab 1: Surge-style Server Status Matrix (`149:3098`)
    pub routes: &'a [DataCenterRoute],
    pub world_groups: &'a [CnAreaWorldGroup],

    // Tab 2: 2-Column Preferences (`165:5006`)
    pub pref: PreferencesTabProps<'a>,
}

pub fn view_upper_content<'a>(props: DashboardUpperProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;
    match props.active_tab {
        DashboardTab::News => view_bento_news_tab(&props, p),
        DashboardTab::SystemStat => view_system_stat_tab(&props, p),
        DashboardTab::Pref => view_preferences_tab(&props.pref, p),
    }
}

// ============================================================================
// Tab 0: Bento News Page (`61:3386` normal / `145:1807` with `Progress bento`)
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

    let right_col: Element<'a, UiMessage> = if props.progress_bento.is_visible() {
        column![
            view_news_list_bento(props, p, true),
            view_progress_bento(props, p),
        ]
        .spacing(8.0)
        .width(Length::Fixed(416.0))
        .height(Length::Fixed(456.0))
        .into()
    } else {
        view_news_list_bento(props, p, false)
    };

    let bento_top = compute_bento_news_top_margin(props.upper_panel_size.1 + 84.0);

    container(
        row![left_col, right_col, horizontal_space()]
            .spacing(8.0)
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .padding(Padding {
        top: bento_top,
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
    let glyphs = ControllerGlyphSet::for_style(props.controller_style);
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
        let (rw, rh) = match props.controller_style {
            ControllerPromptStyle::SteamDeck => (14.5, 12.0),
            ControllerPromptStyle::Xbox => (16.0, 16.0),
        };
        let rstick_icon = container(svg_icon(
            glyphs.stick_r_horizontal,
            rw,
            rh,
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

    let card = mica_carousel_card(
        image_slot,
        footer,
        p,
        props.mica_set.map(|m| &m.carousel),
        props.mica_set.map(|m| &m.carousel_footer),
        RADIUS_MD,
        hovered,
        props.active_banner_image.is_some(),
    );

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

    let ver_color = if p.is_dark {
        p.text_secondary
    } else {
        p.text_muted
    };
    let version_row = container(
        row![
            text("游戏二进制版本")
                .size(FONT_XS)
                .color(p.text_secondary)
                .wrapping(text::Wrapping::None),
            horizontal_space(),
            text(props.binary_version_label)
                .size(FONT_XS)
                .color(ver_color)
                .wrapping(text::Wrapping::None),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .padding(Padding::from([0.0, 16.0]))
    .width(Length::Fill);

    let card_inner = column![
        grid,
        vertical_space().height(Length::Fixed(24.0)),
        divider,
        vertical_space().height(Length::Fixed(15.0)),
        version_row,
    ]
    .spacing(0.0)
    .width(Length::Fill)
    .height(Length::Fill);

    let card = mica_bento_card(
        card_inner,
        p,
        props.mica_set.map(|m| &m.quick_links),
        340.0,
        288.0,
        RADIUS_MD,
        card_elevated,
    );

    mouse_area(card)
        .on_enter(UiMessage::HoverQuickLinkCard)
        .into()
}

fn view_news_list_bento<'a>(
    props: &DashboardUpperProps<'a>,
    p: PaletteTokens,
    compact_scrollable: bool,
) -> Element<'a, UiMessage> {
    let hovered = props.focus == FocusId::NewsList;
    let card_h = if compact_scrollable { 328.0 } else { 456.0 };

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

    let list_inner = container(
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
        bottom: 16.0,
        left: 16.0,
    })
    .width(Length::Fixed(416.0));

    let fg_content: Element<'a, UiMessage> = if compact_scrollable {
        scrollable(list_inner)
            .id(scrollable::Id::new(NEWS_COMPACT_SCROLL_ID))
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new()
                    .width(0)
                    .margin(0)
                    .scroller_width(0),
            ))
            .width(Length::Fixed(416.0))
            .height(Length::Fixed(card_h))
            .into()
    } else {
        list_inner.height(Length::Fixed(card_h)).into()
    };

    let mica_surf = if compact_scrollable {
        props.mica_set.map(|m| &m.news_list_compact)
    } else {
        props.mica_set.map(|m| &m.news_list)
    };

    let card = mica_bento_card_with_overhang(
        fg_content,
        p,
        mica_surf,
        400.0,
        card_h,
        16.0,
        RADIUS_MD,
        hovered,
    );

    mouse_area(card)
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

/// Renders all 8 Figma variants of `Progress bento` (`143:1700`, `400 × 120`).
fn view_progress_bento<'a>(
    props: &DashboardUpperProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let elevated = props.focus == FocusId::NewsProgressBento;
    let inner: Element<'a, UiMessage> = match props.progress_bento {
        ProgressBentoState::Hidden => container(text("")).into(),

        ProgressBentoState::AwaitDownload => container(
            row![
                text("安装游戏").size(FONT_LG).color(p.text_primary),
                horizontal_space(),
                svg_icon(SvgIcon::DownloadLine, 24.0, 24.0, Some(p.accent)),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .padding(Padding::from([0.0, 16.0]))
        .width(Length::Fixed(400.0))
        .height(Length::Fixed(120.0))
        .align_y(Alignment::Center)
        .into(),

        ProgressBentoState::AwaitPatch { target_version } => container(
            row![
                column![
                    text("游戏需要更新").size(FONT_LG).color(p.text_primary),
                    text(target_version.as_str())
                        .size(FONT_XS)
                        .color(p.text_muted)
                        .wrapping(text::Wrapping::None),
                ]
                .spacing(4.0),
                horizontal_space(),
                svg_icon(SvgIcon::DownloadLine, 24.0, 24.0, Some(p.accent)),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .padding(Padding::from([0.0, 16.0]))
        .width(Length::Fixed(400.0))
        .height(Length::Fixed(120.0))
        .align_y(Alignment::Center)
        .into(),

        ProgressBentoState::ResourcesCounting => view_progress_bento_column(
            p,
            Some("准备开始下载"),
            "正进行资源预统计",
            None,
            0.0,
            false,
            "",
            None,
        ),

        ProgressBentoState::Downloading {
            percent_text,
            ratio_0_to_1,
            bytes_and_speed,
            eta_text,
        } => view_progress_bento_column(
            p,
            Some("正在下载"),
            percent_text,
            Some(SvgIcon::PauseLine),
            *ratio_0_to_1,
            false,
            bytes_and_speed,
            Some(eta_text.as_str()),
        ),

        ProgressBentoState::DownloadPaused {
            percent_text,
            ratio_0_to_1,
            bytes_text,
        } => view_progress_bento_column(
            p,
            Some("下载暂停"),
            percent_text,
            Some(SvgIcon::PlayLine),
            *ratio_0_to_1,
            false,
            bytes_text,
            None,
        ),

        ProgressBentoState::DownloadError {
            ratio_0_to_1,
            reason,
        } => view_progress_bento_column(
            p,
            Some("下载出错"),
            "出现错误",
            Some(SvgIcon::RefreshLine),
            *ratio_0_to_1,
            true,
            reason,
            None,
        ),

        ProgressBentoState::AssetMerging {
            percent_text,
            ratio_0_to_1,
            bytes_and_speed,
            eta_text,
        } => view_progress_bento_column(
            p,
            Some("资源整理中"),
            percent_text,
            None,
            *ratio_0_to_1,
            false,
            bytes_and_speed,
            Some(eta_text.as_str()),
        ),

        ProgressBentoState::AssetMergedError {
            ratio_0_to_1,
            reason,
        } => view_progress_bento_column(
            p,
            None,
            "资源整理出错",
            Some(SvgIcon::RefreshLine),
            *ratio_0_to_1,
            true,
            reason,
            None,
        ),
    };

    let card = mica_bento_card(
        inner,
        p,
        props.mica_set.map(|m| &m.progress_bento),
        400.0,
        120.0,
        RADIUS_MD,
        elevated,
    );

    let mut area = mouse_area(card).on_enter(UiMessage::HoverProgressBento);
    if props.progress_bento.is_actionable() {
        area = area
            .on_press(UiMessage::ProgressBentoActionPressed)
            .interaction(mouse::Interaction::Pointer);
    }
    row![area, horizontal_space()]
        .width(Length::Fixed(416.0))
        .height(Length::Fixed(120.0))
        .into()
}

#[allow(clippy::too_many_arguments)]
fn view_progress_bento_column<'a>(
    p: PaletteTokens,
    kicker: Option<&'static str>,
    headline: &'a str,
    right_icon: Option<SvgIcon>,
    ratio_0_to_1: f32,
    is_error_bar: bool,
    footer_left: &'a str,
    footer_right: Option<&'a str>,
) -> Element<'a, UiMessage> {
    const INNER_W: f32 = 368.0; // `400 - 16 * 2`

    let mut title_stack = column![].spacing(0.0);
    if let Some(k) = kicker {
        title_stack = title_stack.push(text(k).size(FONT_NEWS).color(p.text_secondary));
    }
    title_stack = title_stack.push(text(headline).size(FONT_LG).color(p.text_primary));

    let mut header_row = row![title_stack, horizontal_space()]
        .align_y(Alignment::End)
        .width(Length::Fill);
    if let Some(ic) = right_icon {
        header_row = header_row.push(svg_icon(ic, 24.0, 24.0, Some(p.text_primary)));
    }

    let clamped = ratio_0_to_1.clamp(0.0, 1.0);
    let fill_w = (INNER_W * clamped).round();
    let fill_color = if is_error_bar { p.danger } else { p.accent };

    let track = container(text(""))
        .width(Length::Fixed(INNER_W))
        .height(Length::Fixed(4.0))
        .style(move |_theme| container::Style {
            background: Some(Background::Color(p.border_strong)), // `#CBD5E1`
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_PILL.into(),
            },
            ..Default::default()
        });

    let fill_bar = row![
        container(text(""))
            .width(Length::Fixed(fill_w))
            .height(Length::Fixed(4.0))
            .style(move |_theme| container::Style {
                background: Some(Background::Color(fill_color)),
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: RADIUS_PILL.into(),
                },
                ..Default::default()
            }),
        horizontal_space(),
    ]
    .width(Length::Fixed(INNER_W))
    .height(Length::Fixed(4.0));

    let progress_bar = stack![track, fill_bar]
        .width(Length::Fixed(INNER_W))
        .height(Length::Fixed(4.0));

    let mut footer_row = row![
        text(truncate_visual_units(footer_left, 42))
            .size(FONT_XS)
            .color(p.text_secondary)
            .wrapping(text::Wrapping::None),
        horizontal_space(),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .height(Length::Fixed(16.0));

    if let Some(r_txt) = footer_right.filter(|s| !s.is_empty()) {
        footer_row = footer_row.push(
            text(r_txt)
                .size(FONT_XS)
                .color(p.text_secondary)
                .wrapping(text::Wrapping::None),
        );
    }

    container(
        column![header_row, progress_bar, footer_row]
            .spacing(5.0)
            .width(Length::Fixed(INNER_W))
            .align_x(Alignment::Start),
    )
    .padding(16.0)
    .width(Length::Fixed(400.0))
    .height(Length::Fixed(120.0))
    .align_y(Alignment::Center)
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

/// Returns `true` when `s` starts with a fullwidth CJK opening punctuation mark whose glyph
/// carries ~0.48em of leading left whitespace (e.g. `《`, `【`, `「`, `『`, `（`).
fn starts_with_cjk_open_punct(s: &str) -> bool {
    matches!(
        s.chars().next(),
        Some('《' | '【' | '「' | '『' | '（' | '〈' | '［' | '｛')
    )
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
    let hanging_open_punct = tag_opt.is_none() && starts_with_cjk_open_punct(&item.title);
    // Optical hanging alignment: fullwidth opening marks (`《`, `【`, `「`, ...) carry ~0.48em
    // (~6.7px at 14px) of leading left whitespace. Compensate via the column gap so the first
    // visible stroke aligns cleanly with regular lines (`12/1~12/3`, `最终幻想14`, `FAN FESTIVAL`).
    let (row_gap, body_w) = if hanging_open_punct {
        (0.5_f32, 324.5_f32)
    } else {
        (7.0_f32, 318.0_f32)
    };
    let tag_w = tag_opt.map(|(_, w)| w + 4.0).unwrap_or(0.0);
    let avail_title_px = body_w - tag_w - if selected_with_tag { 6.0 } else { 0.0 };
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
            .width(Length::Fixed(body_w))
            .height(Length::Fixed(19.0))
            .align_y(Alignment::Center),
    ]
    .spacing(row_gap)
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
pub(crate) fn truncate_visual_units(s: &str, max_units: usize) -> String {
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
// Tab 1: Surge-Inspired Server Status Matrix (`149:3098` & `164:4565`)
// ============================================================================

const CANONICAL_CN_DCS: &[(&str, &[&str])] = &[
    (
        "陆行鸟",
        &[
            "拉诺西亚",
            "幻影群岛",
            "神意之地",
            "萌芽池",
            "红玉海",
            "宇宙和音",
            "沃仙曦染",
            "晨曦王座",
        ],
    ),
    (
        "莫古力",
        &[
            "潮风亭",
            "神拳痕",
            "白银乡",
            "白金幻象",
            "旅人栈桥",
            "拂晓之间",
            "龙巢神殿",
            "梦羽宝境",
        ],
    ),
    (
        "猫小胖",
        &[
            "紫水栈桥",
            "延夏",
            "静语庄园",
            "摩杜纳",
            "海猫茶屋",
            "柔风海湾",
            "琥珀原",
        ],
    ),
    (
        "豆豆柴",
        &["水晶塔", "银泪湖", "太阳海岸", "伊修加德", "红茶川"],
    ),
];

fn view_system_stat_tab<'a>(
    props: &DashboardUpperProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let mut sections_col = column![].width(Length::Fill).height(Length::Fill);

    for (dc_idx, &(dc_name, fallback_worlds)) in CANONICAL_CN_DCS.iter().enumerate() {
        if dc_idx > 0 {
            sections_col = sections_col.push(vertical_space());
        }

        let route_open = props
            .routes
            .iter()
            .find(|r| r.name == dc_name)
            .map(|r| r.is_open)
            .unwrap_or(true);

        let live_group = props.world_groups.iter().find(|g| g.area_name == dc_name);

        let mut tiles_row = row![].spacing(4.0).height(Length::Fixed(57.0));
        if let Some(grp) = live_group.filter(|g| !g.worlds.is_empty()) {
            for w in grp.worlds.iter().take(8) {
                tiles_row = tiles_row.push(view_world_tile(
                    p,
                    &w.name,
                    w.running,
                    w.transfer_out,
                    w.transfer_in,
                    w.can_create_char,
                    w.special_tag(),
                ));
            }
        } else {
            for &w_name in fallback_worlds.iter().take(8) {
                let fallback_w = CnWorldStatus {
                    name: w_name.to_string(),
                    running: route_open,
                    is_new_preferred: false,
                    is_preferred: false,
                    transfer_in: false,
                    transfer_out: false,
                    can_create_char: false,
                };
                tiles_row = tiles_row.push(view_world_tile(
                    p,
                    w_name,
                    fallback_w.running,
                    fallback_w.transfer_out,
                    fallback_w.transfer_in,
                    fallback_w.can_create_char,
                    fallback_w.special_tag(),
                ));
            }
        }

        let dc_section = column![
            text(dc_name).size(FONT_LG).color(p.text_primary),
            tiles_row,
        ]
        .spacing(4.0)
        .width(Length::Fixed(912.0));

        sections_col = sections_col.push(dc_section);
    }

    let (panel_w, panel_h) = props.upper_panel_size;
    let inner = container(sections_col)
        .padding(16.0)
        .width(Length::Fixed(panel_w))
        .height(Length::Fixed(panel_h));

    let card = mica_bento_card(
        inner,
        p,
        props.mica_set.map(|m| &m.status_panel),
        panel_w,
        panel_h,
        RADIUS_MD,
        false,
    );

    container(card)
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

/// Renders Figma `World tile` (`162:3568`): `110.5 × 57`, `p = 4px`, `rounded = 2px`,
/// `#10B981` (`Operational`) / `#EF4444` (`Down`).
fn view_world_tile<'a>(
    p: PaletteTokens,
    world_name: &'a str,
    operational: bool,
    transfer_out: bool,
    transfer_in: bool,
    can_create_char: bool,
    special_tag: &'static str,
) -> Element<'a, UiMessage> {
    let tile_bg = if operational { p.accent } else { p.danger };
    let restricted_tint = Color::from_rgba(1.0, 1.0, 1.0, 0.30);
    let icon_tint = |allowed: bool| {
        if allowed {
            Color::WHITE
        } else {
            restricted_tint
        }
    };

    let icons_row = row![
        svg_icon(
            SvgIcon::UserSharedLine,
            14.0,
            14.0,
            Some(icon_tint(transfer_out)),
        ),
        svg_icon(
            SvgIcon::UserReceivedLine,
            14.0,
            14.0,
            Some(icon_tint(transfer_in)),
        ),
        svg_icon(
            SvgIcon::UserAddLine,
            14.0,
            14.0,
            Some(icon_tint(can_create_char)),
        ),
    ]
    .spacing(2.0)
    .align_y(Alignment::Center);

    let bottom_row = row![
        icons_row,
        horizontal_space(),
        text(special_tag)
            .size(FONT_XS)
            .color(Color::from_rgba(1.0, 1.0, 1.0, 0.60))
            .wrapping(text::Wrapping::None),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    container(
        column![
            text(world_name)
                .size(FONT_NEWS)
                .color(Color::WHITE)
                .wrapping(text::Wrapping::None),
            vertical_space(),
            bottom_row,
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .padding(4.0)
    .width(Length::Fixed(110.5))
    .height(Length::Fixed(57.0))
    .style(move |_theme| container::Style {
        background: Some(Background::Color(tile_bg)),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 2.0.into(),
        },
        ..Default::default()
    })
    .into()
}
