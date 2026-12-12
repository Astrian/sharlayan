//! Figma 4-Category Split Preferences View & Modal Overlays (`ui/views/preferences.rs`).
//!
//! Implements:
//! - `165:5006`: 2-column Preferences split (`180 × 456` left `Categories list` + `756 × 456` right scrollable `body`)
//! - `171:5755`: `游戏与环境` (`盛趣通行证`, `存储位置`, `PROTON 环境`, `高级`)
//! - `171:5836`: `网络与更新` (`速度限制`, `资源整理优化 -> 整理方案`)
//! - `180:6471`: `个性化` (`4 × 2` `主界面背景图片` grid with `bg_selected_corner` + `手柄按键提示`)
//! - `180:6572`: `关于` (`关于 SHARLAYAN` + `关于《最终幻想 XIV》`)
//! - `180:6672` / `181:348`: Floating `Context menu` overlay
//! - `188:6956`: 5-Button Random Sequence Reinstall Confirmation Modal (`重新安装游戏`)
//! - Handheld-friendly Custom Storage Path Modal fallback for `gamescope`.

use std::path::PathBuf;

use iced::font::Weight;
use iced::mouse;
use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, image, mouse_area, row, rule,
    scrollable, stack, text, text_input, vertical_space,
};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Font, Length, Padding, Shadow,
    Theme, Vector,
};
use sharlayan_core::config::{AssetMergePreference, ControllerPromptStyle};

use crate::ui::focus::FocusId;
use crate::ui::mica::{mica_bento_card, DashboardMicaSet};
use crate::ui::theme::{
    figma_controller_prompt_button_style, figma_input_style, figma_primary_button_style,
    focusable_outline_button, with_focus_outline, PaletteTokens, FOCUS_OUTLINE_BLEED, FONT_BODY,
    FONT_LG, FONT_NEWS, FONT_XS, RADIUS_MD, RADIUS_PILL,
};
use crate::ui::views::{
    svg_icon, ControllerGlyphSet, PrefCategory, PrefContextMenuKind, ReinstallChallengeKey,
    SvgIcon, UiMessage,
};

pub const PREF_BODY_SCROLL_ID: &str = "sharlayan-pref-body-scroll";
pub const PREF_SPEED_LIMIT_INPUT_ID: &str = "sharlayan-pref-speed-limit-input";
pub const PREF_CUSTOM_PATH_INPUT_ID: &str = "sharlayan-pref-custom-path-input";
pub const ACKNOWLEDGEMENTS_SCROLL_ID: &str = "sharlayan-acknowledgements-scroll";

const BODY_CONTENT_WIDTH: f32 = 628.0;
const ROW_INNER_H_PAD: f32 = 4.0;
const STATIC_ROW_H_PAD: f32 = FOCUS_OUTLINE_BLEED + ROW_INNER_H_PAD;

#[derive(Debug, Clone)]
pub enum ContextMenuAction {
    SelectStorageHomeDefault,
    SelectStoragePartition { mount_path: PathBuf, label: String },
    SelectStorageExternal { game_path: PathBuf, label: String },
    PickCustomStorageDirectory,
    ConfirmMigrateExistingFiles { target_path: PathBuf },
    ConfirmSwitchWithoutMigration { target_path: PathBuf },
    SelectProtonAuto,
    SelectProtonNamed(String),
    SelectDataCenter(String),
    RunPhase1RecentRepair,
    RunFastVerify,
    RunDeepRepair,
    OpenReinstallModal,
    ConfirmSteamShortcutWithRestart,
    ConfirmSteamShortcutDirectWrite,
    SelectControllerStyle(ControllerPromptStyle),
    SelectAssetMergePreference(AssetMergePreference),
}

#[derive(Debug, Clone)]
pub struct PrefContextMenuItem {
    pub section_header_above: Option<String>,
    pub divider_above: bool,
    pub label: String,
    pub sublabel: Option<String>,
    pub checked: bool,
    pub dangerous: bool,
    pub action: ContextMenuAction,
}

#[derive(Debug, Clone)]
pub struct PrefContextMenuModal {
    pub title: Option<String>,
    pub items: Vec<PrefContextMenuItem>,
    pub focused_idx: usize,
}

pub struct PreferencesTabProps<'a> {
    pub base_sans_font: Font,
    pub active_category: PrefCategory,
    pub focus: FocusId,
    pub mica_set: Option<&'a DashboardMicaSet>,
    pub upper_panel_size: (f32, f32),
    pub is_logged_in: bool,
    pub account_masked: &'a str,
    pub storage_display_label: &'a str,
    pub storage_free_space_footer: &'a str,
    pub storage_migrating: bool,
    pub is_sdcard_target: bool,
    pub asset_merge_preference: AssetMergePreference,
    pub speed_limit_input: &'a str,
    pub speed_limit_editing: bool,
    pub proton_display_label: &'a str,
    pub proton_repairing: bool,
    pub selected_dc_name: &'a str,
    pub steam_shortcut_label: &'a str,
    pub steam_shortcut_disabled: bool,
    pub launcher_update_row_title: String,
    pub launcher_update_right_label: String,
    pub launcher_update_busy: bool,
    pub launcher_update_badge: bool,
    pub launcher_update_notes: Option<&'a str>,
    pub auto_check_launcher_update: bool,
    pub controller_style: ControllerPromptStyle,
    pub wallpaper_thumbs: &'a [Option<image::Handle>; 8],
    pub selected_wallpaper_slot: usize,
    pub status_banner: Option<&'a str>,
}

/// Authoritative interactive `FocusId::PrefItem(idx)` count per category, shared with `app.rs` & `focus.rs`.
pub fn pref_item_count_for_category(cat: PrefCategory, _is_sdcard_target: bool) -> usize {
    match cat {
        PrefCategory::GameAndEnv => 8,
        // `速度限制` (`0`) + `整理方案` (`1`) are visible and interactive across ALL storage media!
        PrefCategory::NetworkAndUpdate => 2,
        PrefCategory::Personalization => 1,
        PrefCategory::Information => 10,
    }
}

pub fn view_preferences_tab<'a>(
    props: &PreferencesTabProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let sidebar = view_categories_sidebar(props, p);
    let body = view_category_body(props, p);

    container(
        row![sidebar, body]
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

// ============================================================================
// Left `180 × 456` Categories Sidebar (`165:5006`)
// ============================================================================

fn view_categories_sidebar<'a>(
    props: &PreferencesTabProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let sidebar_elevated = matches!(props.focus, FocusId::PrefSidebar(_));

    let mut top_group = column![].spacing(0.0).width(Length::Fill);
    for cat in PrefCategory::TOP_THREE {
        top_group = top_group.push(view_category_nav_item(props, p, cat));
    }

    let bottom_info = view_category_nav_item(props, p, PrefCategory::Information);

    let (_panel_w, panel_h) = props.upper_panel_size;
    let inner = container(
        column![top_group, vertical_space(), bottom_info]
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .padding(8.0 - FOCUS_OUTLINE_BLEED)
    .width(Length::Fixed(180.0))
    .height(Length::Fixed(panel_h));

    mica_bento_card(
        inner,
        p,
        props.mica_set.map(|m| &m.pref_categories),
        180.0,
        panel_h,
        RADIUS_MD,
        sidebar_elevated,
    )
}

fn view_category_nav_item<'a>(
    props: &PreferencesTabProps<'a>,
    p: PaletteTokens,
    cat: PrefCategory,
) -> Element<'a, UiMessage> {
    let selected = props.active_category == cat;
    let focused = props.focus == FocusId::PrefSidebar(cat);
    let fg_color = if selected {
        Color::WHITE
    } else {
        p.text_primary
    };

    let mut content_row = row![
        svg_icon(cat.icon(), 18.0, 18.0, Some(fg_color)),
        text(cat.title()).size(FONT_NEWS).color(fg_color),
    ]
    .spacing(6.0)
    .width(Length::Fill)
    .height(Length::Fill)
    .align_y(Alignment::Center);

    if cat == PrefCategory::Information && props.launcher_update_badge {
        let (badge_bg, badge_fg) = if selected {
            (Color::from_rgba(1.0, 1.0, 1.0, 0.22), Color::WHITE)
        } else {
            (p.accent, Color::WHITE)
        };
        let badge = container(
            text("新版本")
                .size(10.5)
                .color(badge_fg)
                .wrapping(text::Wrapping::None),
        )
        .padding(Padding::from([1.5, 6.0]))
        .style(move |_theme| container::Style {
            background: Some(Background::Color(badge_bg)),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_PILL.into(),
            },
            ..Default::default()
        });
        content_row = content_row.push(horizontal_space()).push(badge);
    }

    let btn = button(content_row)
    .padding(Padding::from([0.0, 8.0]))
    .width(Length::Fixed(164.0))
    .height(Length::Fixed(34.0))
    .style(move |_theme: &Theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = if selected {
            if matches!(status, button::Status::Pressed) {
                p.accent_active
            } else {
                p.accent
            }
        } else if hovered {
            if p.is_dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.08)
            } else {
                Color::from_rgba(17.0 / 255.0, 24.0 / 255.0, 39.0 / 255.0, 0.05)
            }
        } else {
            Color::TRANSPARENT
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: fg_color,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 4.0.into(),
            },
            shadow: Shadow::default(),
        }
    })
    .on_press(UiMessage::SelectPrefCategory(cat));

    with_focus_outline(btn, p, focused, 4.0)
}

// ============================================================================
// Right `756 × 456` Scrollable Category Body (`171:5755`, `171:5836`, `180:6471`, `180:6572`)
// ============================================================================

fn view_category_body<'a>(
    props: &PreferencesTabProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let body_elevated = matches!(
        props.focus,
        FocusId::PrefItem(_) | FocusId::PrefWallpaper(_)
    );

    let sections: Element<'a, UiMessage> = match props.active_category {
        PrefCategory::GameAndEnv => view_cat_game_and_env(props, p),
        PrefCategory::NetworkAndUpdate => view_cat_network_and_update(props, p),
        PrefCategory::Personalization => view_cat_personalization(props, p),
        PrefCategory::Information => view_cat_information(props, p),
    };

    let mut content_col = column![].spacing(20.0).width(Length::Fill);
    if let Some(banner) = props.status_banner.filter(|s| !s.trim().is_empty()) {
        content_col = content_col.push(view_status_notice_banner(p, banner));
    }
    content_col = content_col.push(sections);

    let padded = container(content_col)
        .padding(Padding {
            top: 16.0,
            right: 64.0 - STATIC_ROW_H_PAD,
            bottom: 24.0,
            left: 64.0 - STATIC_ROW_H_PAD,
        })
        .width(Length::Fill);

    let (panel_w, panel_h) = props.upper_panel_size;
    let body_w = (panel_w - 188.0).max(200.0);
    let scroll = scrollable(padded)
        .id(scrollable::Id::new(PREF_BODY_SCROLL_ID))
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::new()
                .width(4)
                .margin(2)
                .scroller_width(4),
        ))
        .width(Length::Fixed(body_w))
        .height(Length::Fixed(panel_h));

    mica_bento_card(
        scroll,
        p,
        props.mica_set.map(|m| &m.pref_body),
        body_w,
        panel_h,
        RADIUS_MD,
        body_elevated,
    )
}

/// Category 0: `游戏与环境` (`171:5755`) — 8 interactive items (`0..8`).
fn view_cat_game_and_env<'a>(
    props: &PreferencesTabProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let account_val = if props.is_logged_in {
        props.account_masked
    } else {
        "未登录"
    };
    let auth_action_row = if props.is_logged_in {
        view_interactive_pref_row(
            p,
            props.focus,
            1,
            "退出登录",
            true,
            PrefRightWidget::ActionArrow,
            UiMessage::ConfirmLogout,
        )
    } else {
        view_interactive_pref_row(
            p,
            props.focus,
            1,
            "前往登录",
            false,
            PrefRightWidget::ActionArrow,
            UiMessage::OpenLoginScreen,
        )
    };

    let sec_account = column![
        view_section_title(p, props.base_sans_font, "盛趣通行证"),
        view_section_divider(p),
        view_static_pref_row(p, "已登录的通行证", account_val),
        view_section_divider(p),
        view_interactive_pref_row(
            p,
            props.focus,
            0,
            "管理通行证",
            false,
            PrefRightWidget::ActionArrow,
            UiMessage::OpenExternalUrl("https://i.sdo.com/".to_string()),
        ),
        view_section_divider(p),
        auth_action_row,
        view_section_divider(p),
    ]
    .spacing(2.0)
    .width(Length::Fill);

    let storage_row: Element<'a, UiMessage> = if props.storage_migrating {
        view_disabled_pref_text_row(p, props.focus, 2, "选择存储位置", "正在迁移")
    } else {
        view_interactive_pref_row(
            p,
            props.focus,
            2,
            "选择存储位置",
            false,
            PrefRightWidget::PlainText(props.storage_display_label),
            UiMessage::OpenPrefContextMenu(PrefContextMenuKind::StorageLocation),
        )
    };

    let sec_storage = column![
        view_section_title(p, props.base_sans_font, "存储位置"),
        view_section_divider(p),
        storage_row,
        view_section_divider(p),
        view_section_footer(p, props.storage_free_space_footer),
    ]
    .spacing(2.0)
    .width(Length::Fill);

    let proton_repair_row: Element<'a, UiMessage> = if props.proton_repairing {
        view_disabled_pref_text_row(p, props.focus, 4, "兼容层修复", "正在修复")
    } else {
        view_interactive_pref_row(
            p,
            props.focus,
            4,
            "兼容层修复",
            false,
            PrefRightWidget::ActionArrow,
            UiMessage::RepairProtonPrefixPressed,
        )
    };

    let sec_proton = column![
        view_section_title(p, props.base_sans_font, "PROTON 环境"),
        view_section_divider(p),
        view_interactive_pref_row(
            p,
            props.focus,
            3,
            "指定 Proton 版本",
            false,
            PrefRightWidget::PlainText(props.proton_display_label),
            UiMessage::OpenPrefContextMenu(PrefContextMenuKind::ProtonVersion),
        ),
        view_section_divider(p),
        proton_repair_row,
        view_section_divider(p),
        view_section_footer(
            p,
            "如果找不到指定的 Proton 版本，请确认该版本已在 Steam 或 Lutris 安装。游戏无法正常启动时，可以先尝试修复 Proton 兼容层。",
        ),
    ]
    .spacing(2.0)
    .width(Length::Fill);

    let steam_shortcut_row: Element<'a, UiMessage> = if props.steam_shortcut_disabled {
        view_disabled_pref_text_row(
            p,
            props.focus,
            7,
            "添加到 Steam 游戏库",
            props.steam_shortcut_label,
        )
    } else {
        let right_widget = if props.steam_shortcut_label.is_empty() {
            PrefRightWidget::ActionArrow
        } else {
            PrefRightWidget::PlainText(props.steam_shortcut_label)
        };
        view_interactive_pref_row(
            p,
            props.focus,
            7,
            "添加到 Steam 游戏库",
            false,
            right_widget,
            UiMessage::SteamShortcutRowPressed,
        )
    };

    let sec_advanced = column![
        view_section_title(p, props.base_sans_font, "高级"),
        view_section_divider(p),
        view_interactive_pref_row(
            p,
            props.focus,
            5,
            "启动时进入的大区",
            false,
            PrefRightWidget::PlainText(props.selected_dc_name),
            UiMessage::OpenPrefContextMenu(PrefContextMenuKind::EntryDataCenter),
        ),
        view_section_divider(p),
        view_interactive_pref_row(
            p,
            props.focus,
            6,
            "游戏资源修复",
            false,
            PrefRightWidget::ActionArrow,
            UiMessage::OpenPrefContextMenu(PrefContextMenuKind::GameRepair),
        ),
        view_section_divider(p),
        steam_shortcut_row,
        view_section_divider(p),
        view_section_footer(
            p,
            "在 7.59 补丁中，中国区服务器已在游戏内中集成大区选择功能。如果这个设定被回退，可以在此指定进入的大区。\n如果游戏出现贴图、资源错误或闪退现象，请先确认是否有相同问题回报。如果无法解决，再在此修复资源。",
        ),
    ]
    .spacing(2.0)
    .width(Length::Fill);

    column![sec_account, sec_storage, sec_proton, sec_advanced]
        .spacing(28.0)
        .width(Length::Fill)
        .into()
}

/// Category 1: `网络与更新` (`171:5836`) — 1 or 2 interactive items.
fn view_cat_network_and_update<'a>(
    props: &PreferencesTabProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let speed_focused = props.focus == FocusId::PrefItem(0);
    let speed_editing = props.speed_limit_editing;
    let speed_input = text_input("0 代表不作限制", props.speed_limit_input)
        .id(text_input::Id::new(PREF_SPEED_LIMIT_INPUT_ID))
        .on_input(UiMessage::SpeedLimitInputChanged)
        .size(FONT_XS)
        .padding(Padding::from([3.0, 8.0]))
        .width(Length::Fixed(134.0))
        .style(move |_theme: &Theme, status| {
            let active = speed_editing || matches!(status, text_input::Status::Focused);
            text_input::Style {
                background: Background::Color(if p.is_dark {
                    Color::from_rgba(30.0 / 255.0, 41.0 / 255.0, 59.0 / 255.0, 0.85)
                } else {
                    Color::from_rgba(248.0 / 255.0, 250.0 / 255.0, 252.0 / 255.0, 0.90)
                }),
                border: Border {
                    color: if active { p.accent } else { p.border_subtle },
                    width: 1.0,
                    radius: 4.0.into(),
                },
                icon: p.text_muted,
                placeholder: p.text_muted,
                value: p.text_secondary,
                selection: p.accent_soft_bg,
            }
        });

    let speed_row_inner = container(
        row![
            text("下载任务最高速度（千字节每秒，kB/s）")
                .size(FONT_NEWS)
                .color(p.text_primary),
            horizontal_space(),
            speed_input,
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .padding(Padding::from([0.0, ROW_INNER_H_PAD]))
    .width(Length::Fixed(BODY_CONTENT_WIDTH + ROW_INNER_H_PAD * 2.0))
    .height(Length::Fixed(35.0))
    .align_y(Alignment::Center);

    let speed_row = mouse_area(with_focus_outline(speed_row_inner, p, speed_focused, 4.0))
        .on_enter(UiMessage::HoverPrefItem(0))
        .on_press(UiMessage::FocusSpeedLimitInput);

    let sec_speed = column![
        view_section_title(p, props.base_sans_font, "速度限制"),
        view_section_divider(p),
        speed_row,
        view_section_divider(p),
        view_section_footer(p, "填写 0 或留空代表不限制最高下载速度。"),
    ]
    .spacing(2.0)
    .width(Length::Fill);

    let merge_pref_row: Element<'a, UiMessage> = view_interactive_pref_row(
        p,
        props.focus,
        1,
        "整理方案",
        false,
        PrefRightWidget::PlainText(
            props
                .asset_merge_preference
                .display_label_for_sdcard(props.is_sdcard_target),
        ),
        UiMessage::OpenPrefContextMenu(PrefContextMenuKind::AssetMergePreference),
    );

    let merge_pref_footer = if props.is_sdcard_target {
        "「注重质量」将会优先保证资源整理质量，并借助内置 SSD 优化资源整理速度；「注重效率」将会优先保证小体积补丁快速更新，同时优化内置 SSD 的空间占用与读写磨损，但可能偶发资源损坏的情况。"
    } else {
        "「注重质量」将会优先保证资源整理质量，并在此基础上优化整理速度；「注重速度」将会优先保证小体积补丁快速更新，但可能偶发资源损坏的情况。"
    };

    let sec_merge_pref = column![
        view_section_title(p, props.base_sans_font, "资源整理优化"),
        view_section_divider(p),
        merge_pref_row,
        view_section_divider(p),
        view_section_footer(p, merge_pref_footer),
    ]
    .spacing(2.0)
    .width(Length::Fill);

    column![sec_speed, sec_merge_pref]
        .spacing(28.0)
        .width(Length::Fill)
        .into()
}

/// Category 2: `个性化` (`180:6471`) — `4 × 2` Wallpaper Grid (`FocusId::PrefWallpaper(0..8)`) + 1 `PrefItem(0)`.
fn view_cat_personalization<'a>(
    props: &PreferencesTabProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let build_wp_row = |row_idx: usize| -> Element<'a, UiMessage> {
        let mut r = row![].spacing(4.0).align_y(Alignment::Center);
        for col_idx in 0..4 {
            let slot = row_idx * 4 + col_idx;
            let is_selected = props.selected_wallpaper_slot == slot;
            let is_focused = props.focus == FocusId::PrefWallpaper(slot);

            let thumb_visual: Element<'a, UiMessage> =
                if let Some(ref handle) = props.wallpaper_thumbs[slot] {
                    image(handle.clone())
                        .width(Length::Fixed(153.0))
                        .height(Length::Fixed(86.0))
                        .content_fit(ContentFit::Cover)
                        .filter_method(image::FilterMethod::Linear)
                        .into()
                } else {
                    let placeholder_label = if slot == 0 {
                        "默认银白"
                    } else {
                        "官方壁纸"
                    };
                    container(text(placeholder_label).size(FONT_XS).color(p.text_muted))
                        .width(Length::Fixed(153.0))
                        .height(Length::Fixed(86.0))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .style(move |_theme| container::Style {
                            background: Some(Background::Color(if p.is_dark {
                                Color::from_rgb(30.0 / 255.0, 41.0 / 255.0, 59.0 / 255.0)
                            } else {
                                Color::from_rgb(217.0 / 255.0, 217.0 / 255.0, 217.0 / 255.0)
                            })),
                            ..Default::default()
                        })
                        .into()
                };

            let mut tile_stack = stack![thumb_visual]
                .width(Length::Fixed(153.0))
                .height(Length::Fixed(86.0));

            if is_selected {
                let corner_badge = row![
                    horizontal_space(),
                    svg_icon(SvgIcon::BgSelectedCorner, 13.0, 13.0, None),
                ]
                .width(Length::Fixed(153.0));
                tile_stack = tile_stack.push(corner_badge);
            }

            if is_focused {
                let focus_ring = container(text(""))
                    .width(Length::Fixed(153.0))
                    .height(Length::Fixed(86.0))
                    .style(move |_theme| container::Style {
                        background: None,
                        border: Border {
                            color: p.accent,
                            width: 2.0,
                            radius: 0.0.into(),
                        },
                        ..Default::default()
                    });
                tile_stack = tile_stack.push(focus_ring);
            }

            let tile_btn = button(tile_stack)
                .padding(0.0)
                .width(Length::Fixed(153.0))
                .height(Length::Fixed(86.0))
                .style(|_theme, _status| button::Style {
                    background: None,
                    text_color: Color::WHITE,
                    border: Border::default(),
                    shadow: Shadow::default(),
                })
                .on_press(UiMessage::SelectWallpaperSlot(slot));

            r = r.push(tile_btn);
        }
        r.into()
    };

    let wp_grid =
        container(column![build_wp_row(0), build_wp_row(1)].spacing(4.0)).padding(Padding {
            top: 4.0,
            right: 0.0,
            bottom: 4.0,
            left: STATIC_ROW_H_PAD,
        });

    let sec_wallpaper = column![
        view_section_title(p, props.base_sans_font, "主界面背景图片"),
        view_section_divider(p),
        wp_grid,
        view_section_divider(p),
        view_section_footer(
            p,
            "首张为官方启动器默认银灰纹理，其余来自国服官方启动器主题壁纸。"
        ),
    ]
    .spacing(2.0)
    .width(Length::Fill);

    let sec_controller = column![
        view_section_title(p, props.base_sans_font, "手柄按键提示"),
        view_section_divider(p),
        view_interactive_pref_row(
            p,
            props.focus,
            0,
            "提示风格",
            false,
            PrefRightWidget::PlainText(props.controller_style.display_label()),
            UiMessage::OpenPrefContextMenu(PrefContextMenuKind::ControllerStyle),
        ),
        view_section_divider(p),
        view_section_footer(p, "选择更适合当前掌机品牌的按键提示。"),
    ]
    .spacing(2.0)
    .width(Length::Fill);

    column![sec_wallpaper, sec_controller]
        .spacing(28.0)
        .width(Length::Fill)
        .into()
}

/// Category 3: `关于` (`180:6572`) — 9 interactive items (`0..9`): self-update + auto-check + 7 links.
fn view_cat_information<'a>(
    props: &PreferencesTabProps<'a>,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    const VERSION_STR: &str = concat!("v", env!("CARGO_PKG_VERSION"));

    let update_action_row: Element<'a, UiMessage> = if props.launcher_update_busy {
        view_disabled_pref_text_row(
            p,
            props.focus,
            0,
            props.launcher_update_row_title.clone(),
            props.launcher_update_right_label.clone(),
        )
    } else {
        let right = if props.launcher_update_right_label.is_empty() {
            PrefRightWidget::ActionArrow
        } else {
            PrefRightWidget::OwnedText(props.launcher_update_right_label.clone())
        };
        view_interactive_pref_row(
            p,
            props.focus,
            0,
            props.launcher_update_row_title.clone(),
            false,
            right,
            UiMessage::LauncherUpdateActionPressed,
        )
    };

    let auto_check_row = view_interactive_pref_row(
        p,
        props.focus,
        1,
        "启动时自动检查更新",
        false,
        PrefRightWidget::Switch {
            checked: props.auto_check_launcher_update,
            enabled: true,
        },
        UiMessage::ToggleAutoCheckLauncherUpdate,
    );

    let mut sec_about = column![
        view_section_title(p, props.base_sans_font, "关于 SHARLAYAN"),
        view_section_divider(p),
        view_static_pref_row(p, "版本", VERSION_STR),
        view_section_divider(p),
        update_action_row,
    ]
    .spacing(2.0)
    .width(Length::Fill);

    if let Some(notes) = props.launcher_update_notes.filter(|s| !s.trim().is_empty()) {
        let notes_box = container(
            column![
                text("新版本更新说明")
                    .size(FONT_XS)
                    .color(p.accent),
                text(notes.trim())
                    .size(FONT_XS)
                    .color(p.text_secondary),
            ]
            .spacing(4.0)
            .width(Length::Fill),
        )
        .padding(Padding::from([8.0, 12.0]))
        .width(Length::Fill)
        .style(move |_theme| container::Style {
            background: Some(Background::Color(p.accent_soft_bg)),
            border: Border {
                color: Color {
                    a: 0.25,
                    ..p.accent
                },
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        });
        sec_about = sec_about.push(container(notes_box).padding(Padding::from([4.0, 0.0])));
    }

    sec_about = sec_about
        .push(view_section_divider(p))
        .push(auto_check_row)
        .push(view_section_divider(p))
        .push(view_interactive_pref_row(
            p,
            props.focus,
            2,
            "GitHub 仓库",
            false,
            PrefRightWidget::ActionArrow,
            UiMessage::OpenExternalUrl("https://github.com/Astrian/sharlayan".to_string()),
        ))
        .push(view_section_divider(p))
        .push(view_interactive_pref_row(
            p,
            props.focus,
            3,
            "使用前须知与帮助文档",
            false,
            PrefRightWidget::ActionArrow,
            UiMessage::OpenExternalUrl(
                "https://github.com/Astrian/sharlayan/blob/main/README.md".to_string(),
            ),
        ))
        .push(view_section_divider(p))
        .push(view_interactive_pref_row(
            p,
            props.focus,
            4,
            "开源许可协议（Unlicense）",
            false,
            PrefRightWidget::ActionArrow,
            UiMessage::OpenExternalUrl(
                "https://github.com/Astrian/sharlayan/blob/main/UNLICENSE".to_string(),
            ),
        ))
        .push(view_section_divider(p))
        .push(view_interactive_pref_row(
            p,
            props.focus,
            5,
            "致谢",
            false,
            PrefRightWidget::ActionArrow,
            UiMessage::OpenAcknowledgementsModal,
        ))
        .push(view_section_divider(p))
        .push(view_section_footer(
            p,
            "Sharlayan 是面向 Linux 掌机的第三方《最终幻想 XIV》国服原生启动器，遵循零注入、零插件的纯净客户端原则，与 Square Enix 及盛趣游戏无关联。",
        ));

    let sec_ffxiv = column![
        view_section_title(p, props.base_sans_font, "关于《最终幻想 XIV》"),
        view_section_divider(p),
        view_interactive_pref_row(
            p,
            props.focus,
            6,
            "国服官方网站",
            false,
            PrefRightWidget::ActionArrow,
            UiMessage::OpenExternalUrl("https://ff.web.sdo.com/".to_string()),
        ),
        view_section_divider(p),
        view_interactive_pref_row(
            p,
            props.focus,
            7,
            "石之家官方社区",
            false,
            PrefRightWidget::ActionArrow,
            UiMessage::OpenExternalUrl(
                "https://ff14risingstones.web.sdo.com/pc/index.html#/post".to_string()
            ),
        ),
        view_section_divider(p),
        view_interactive_pref_row(
            p,
            props.focus,
            8,
            "最终幻想 XIV 用户协议",
            false,
            PrefRightWidget::ActionArrow,
            UiMessage::OpenExternalUrl(
                "https://ff.web.sdo.com/web8/index.html#/newstab/newscont/217463".to_string(),
            ),
        ),
        view_section_divider(p),
        view_interactive_pref_row(
            p,
            props.focus,
            9,
            "哔哩哔哩",
            false,
            PrefRightWidget::ActionArrow,
            UiMessage::OpenExternalUrl("https://space.bilibili.com/6655514".to_string()),
        ),
        view_section_divider(p),
    ]
    .spacing(2.0)
    .width(Length::Fill);

    column![sec_about, sec_ffxiv]
        .spacing(28.0)
        .width(Length::Fill)
        .into()
}

// ============================================================================
// Shared Preference Section Atoms (`171:5559`, `171:5963`)
// ============================================================================

enum PrefRightWidget<'a> {
    PlainText(&'a str),
    OwnedText(String),
    ActionArrow,
    Switch { checked: bool, enabled: bool },
}

fn view_section_title<'a>(
    p: PaletteTokens,
    base_sans_font: Font,
    label: &'a str,
) -> Element<'a, UiMessage> {
    let medium_sans = Font {
        weight: Weight::Bold,
        ..base_sans_font
    };
    container(
        text(label)
            .font(medium_sans)
            .size(FONT_XS)
            .color(p.text_secondary),
    )
    .padding(Padding {
        top: 0.0,
        right: STATIC_ROW_H_PAD,
        bottom: 2.0,
        left: STATIC_ROW_H_PAD,
    })
    .into()
}

fn view_section_divider<'a>(p: PaletteTokens) -> Element<'a, UiMessage> {
    container(horizontal_rule(1).style(move |_| rule::Style {
        color: p.border_subtle,
        width: 1,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
    }))
    .padding(Padding::from([0.0, STATIC_ROW_H_PAD]))
    .width(Length::Fill)
    .into()
}

fn view_section_footer<'a>(p: PaletteTokens, copy: &'a str) -> Element<'a, UiMessage> {
    container(text(copy).size(FONT_XS).color(p.text_muted))
        .padding(Padding {
            top: 4.0,
            right: STATIC_ROW_H_PAD,
            bottom: 0.0,
            left: STATIC_ROW_H_PAD,
        })
        .width(Length::Fill)
        .into()
}

fn view_static_pref_row<'a>(
    p: PaletteTokens,
    title: &'static str,
    value: &'a str,
) -> Element<'a, UiMessage> {
    container(
        row![
            text(title).size(FONT_NEWS).color(p.text_primary),
            horizontal_space(),
            text(value).size(FONT_NEWS).color(p.text_muted),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fixed(BODY_CONTENT_WIDTH)),
    )
    .padding(Padding::from([FOCUS_OUTLINE_BLEED, STATIC_ROW_H_PAD]))
    .height(Length::Fixed(35.0 + FOCUS_OUTLINE_BLEED * 2.0))
    .align_y(Alignment::Center)
    .into()
}

fn view_disabled_pref_text_row<'a>(
    p: PaletteTokens,
    current_focus: FocusId,
    item_idx: usize,
    title: impl Into<std::borrow::Cow<'a, str>>,
    status_label: impl Into<std::borrow::Cow<'a, str>>,
) -> Element<'a, UiMessage> {
    let focused = current_focus == FocusId::PrefItem(item_idx);
    let dim_title = Color {
        a: 0.50,
        ..p.text_primary
    };
    let dim_val = Color {
        a: 0.70,
        ..p.text_muted
    };
    let inner = container(
        row![
            text(title.into()).size(FONT_NEWS).color(dim_title),
            horizontal_space(),
            text(status_label.into()).size(FONT_NEWS).color(dim_val),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .padding(Padding::from([0.0, ROW_INNER_H_PAD]))
    .width(Length::Fixed(BODY_CONTENT_WIDTH + ROW_INNER_H_PAD * 2.0))
    .height(Length::Fixed(35.0))
    .align_y(Alignment::Center);

    with_focus_outline(inner, p, focused, 4.0)
}

fn view_interactive_pref_row<'a>(
    p: PaletteTokens,
    current_focus: FocusId,
    item_idx: usize,
    title: impl Into<std::borrow::Cow<'a, str>>,
    dangerous: bool,
    right: PrefRightWidget<'a>,
    on_press: UiMessage,
) -> Element<'a, UiMessage> {
    let focused = current_focus == FocusId::PrefItem(item_idx);
    let title_color = if dangerous { p.danger } else { p.text_primary };

    let right_el: Element<'a, UiMessage> = match right {
        PrefRightWidget::PlainText(val) => text(val).size(FONT_NEWS).color(p.text_muted).into(),
        PrefRightWidget::OwnedText(val) => text(val).size(FONT_NEWS).color(p.text_muted).into(),
        PrefRightWidget::ActionArrow => {
            svg_icon(SvgIcon::ArrowRightLine, 18.0, 18.0, Some(p.text_muted))
        }
        PrefRightWidget::Switch { checked, enabled } => view_figma_switch_pill(p, checked, enabled),
    };

    let btn = button(
        row![
            text(title.into()).size(FONT_NEWS).color(title_color),
            horizontal_space(),
            right_el,
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .padding(Padding::from([0.0, ROW_INNER_H_PAD]))
    .width(Length::Fixed(BODY_CONTENT_WIDTH + ROW_INNER_H_PAD * 2.0))
    .height(Length::Fixed(35.0))
    .style(move |_theme: &Theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = if matches!(status, button::Status::Pressed) {
            Some(Background::Color(Color::from_rgba(
                52.0 / 255.0,
                211.0 / 255.0,
                153.0 / 255.0,
                0.20,
            )))
        } else if hovered {
            Some(Background::Color(if p.is_dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.06)
            } else {
                Color::from_rgba(15.0 / 255.0, 23.0 / 255.0, 42.0 / 255.0, 0.04)
            }))
        } else {
            None
        };
        button::Style {
            background: bg,
            text_color: title_color,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 4.0.into(),
            },
            shadow: Shadow::default(),
        }
    })
    .on_press(on_press);

    mouse_area(with_focus_outline(btn, p, focused, 4.0))
        .on_enter(UiMessage::HoverPrefItem(item_idx))
        .interaction(mouse::Interaction::Pointer)
        .into()
}

/// Figma `Switch` (`171:5963`): `28 × 12` pill (`#10B981` on / `#94A3B8` off) with `15 × 10` white thumb.
fn view_figma_switch_pill<'a>(
    p: PaletteTokens,
    checked: bool,
    enabled: bool,
) -> Element<'a, UiMessage> {
    let alpha = if enabled { 1.0 } else { 0.50 };
    let track_color = if checked {
        Color {
            a: alpha,
            ..p.accent
        }
    } else {
        Color {
            a: alpha,
            ..p.text_muted
        }
    };
    let thumb_color = Color::from_rgba(1.0, 1.0, 1.0, if enabled { 1.0 } else { 0.85 });

    let thumb = container(text(""))
        .width(Length::Fixed(15.0))
        .height(Length::Fixed(10.0))
        .style(move |_theme| container::Style {
            background: Some(Background::Color(thumb_color)),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        });

    let aligned_row = if checked {
        row![horizontal_space(), thumb]
    } else {
        row![thumb, horizontal_space()]
    }
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .height(Length::Fill);

    container(aligned_row)
        .padding(1.0)
        .width(Length::Fixed(28.0))
        .height(Length::Fixed(12.0))
        .style(move |_theme| container::Style {
            background: Some(Background::Color(track_color)),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_PILL.into(),
            },
            ..Default::default()
        })
        .into()
}

fn view_status_notice_banner<'a>(p: PaletteTokens, banner: &'a str) -> Element<'a, UiMessage> {
    container(
        container(text(banner).size(FONT_XS).color(p.text_primary))
            .padding(Padding::from([8.0, 12.0]))
            .width(Length::Fixed(BODY_CONTENT_WIDTH))
            .style(move |_theme| container::Style {
                background: Some(Background::Color(p.accent_soft_bg)),
                border: Border {
                    color: Color::from_rgba(p.accent.r, p.accent.g, p.accent.b, 0.35),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }),
    )
    .padding(Padding::from([0.0, STATIC_ROW_H_PAD]))
    .into()
}

// ============================================================================
// Modal Overlays (`180:6672` Context Menu, `188:6956` 5-Key Reinstall, Custom Path)
// ============================================================================

/// Renders the Figma `Context menu` (`180:6672` / `181:348`) above a dimmed `rgba(15,23,42,0.45)` backdrop.
pub fn view_pref_context_menu_overlay<'a>(
    modal: &'a PrefContextMenuModal,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    const MENU_WIDTH: f32 = 296.0;

    let mut menu_col = column![].spacing(3.0).width(Length::Fill);
    if let Some(ref heading) = modal.title {
        menu_col = menu_col.push(
            container(text(heading.as_str()).size(FONT_XS).color(p.text_secondary))
                .padding(Padding::from([4.0, 10.0])),
        );
        menu_col = menu_col.push(horizontal_rule(1).style(move |_| rule::Style {
            color: p.border_subtle,
            width: 1,
            radius: 0.0.into(),
            fill_mode: rule::FillMode::Full,
        }));
    }

    for (idx, item) in modal.items.iter().enumerate() {
        if item.divider_above {
            menu_col = menu_col.push(horizontal_rule(1).style(move |_| rule::Style {
                color: p.border_subtle,
                width: 1,
                radius: 0.0.into(),
                fill_mode: rule::FillMode::Full,
            }));
        }
        if let Some(ref sec_hdr) = item.section_header_above {
            menu_col = menu_col.push(
                container(text(sec_hdr.as_str()).size(FONT_XS).color(p.text_muted)).padding(
                    Padding {
                        top: 4.0,
                        right: 10.0,
                        bottom: 2.0,
                        left: 10.0,
                    },
                ),
            );
        }

        let focused = modal.focused_idx == idx;
        let label_color = if item.dangerous {
            p.danger
        } else {
            p.text_primary
        };

        let mut text_stack =
            column![text(item.label.as_str()).size(FONT_NEWS).color(label_color)].spacing(1.0);
        if let Some(ref sub) = item.sublabel {
            text_stack = text_stack.push(text(sub.as_str()).size(11.0).color(p.text_secondary));
        }

        let mut item_row = row![text_stack, horizontal_space()]
            .spacing(8.0)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .height(Length::Fill);
        if item.checked {
            item_row = item_row.push(svg_icon(
                SvgIcon::CheckLine,
                16.0,
                16.0,
                Some(p.text_primary),
            ));
        }

        let row_h = if item.sublabel.is_some() { 44.0 } else { 35.0 };
        let btn = button(item_row)
            .padding(Padding::from([0.0, 12.0]))
            .width(Length::Fill)
            .height(Length::Fixed(row_h))
            .style(move |_theme: &Theme, status| {
                let active =
                    focused || matches!(status, button::Status::Hovered | button::Status::Pressed);
                let bg = if active {
                    // Exact Figma `181:348` hover/focus fill: `rgba(52, 211, 153, 0.50)` (`emerald-400` @ 50%)
                    Some(Background::Color(Color::from_rgba(
                        52.0 / 255.0,
                        211.0 / 255.0,
                        153.0 / 255.0,
                        0.50,
                    )))
                } else {
                    None
                };
                button::Style {
                    background: bg,
                    text_color: label_color,
                    border: Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 6.0.into(),
                    },
                    shadow: Shadow::default(),
                }
            })
            .on_press(UiMessage::ActivateContextMenuItem(idx));

        menu_col = menu_col.push(
            mouse_area(btn)
                .on_enter(UiMessage::HoverContextMenuItem(idx))
                .interaction(mouse::Interaction::Pointer),
        );
    }

    let menu_body: Element<'a, UiMessage> = if modal.items.len() > 7 {
        scrollable(menu_col)
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new()
                    .width(4)
                    .margin(1)
                    .scroller_width(4),
            ))
            .height(Length::Fixed(310.0))
            .into()
    } else {
        menu_col.into()
    };

    // Swallow clicks on the card surface itself so only clicking outside closes the popup
    let menu_card = mouse_area(
        container(menu_body)
            .padding(8.0)
            .width(Length::Fixed(MENU_WIDTH))
            .style(floating_modal_card_style(p)),
    )
    .on_press(UiMessage::HoverContextMenuItem(modal.focused_idx));

    let backdrop = mouse_area(
        container(text(""))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_theme| container::Style {
                background: Some(Background::Color(p.bg_overlay)),
                ..Default::default()
            }),
    )
    .on_press(UiMessage::ClosePrefOverlay);

    let positioned = container(
        row![horizontal_space(), menu_card]
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Center),
    )
    .padding(Padding {
        top: 16.0,
        right: 72.0,
        bottom: 76.0,
        left: 0.0,
    })
    .width(Length::Fill)
    .height(Length::Fill);

    stack![backdrop, positioned]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Renders Figma `188:6956` (`450 × 380` 5-Button Random Sequence Reinstall Confirmation Modal).
pub fn view_reinstall_confirm_modal<'a>(
    sequence: &'a [ReinstallChallengeKey; 5],
    matched_len: usize,
    controller_style: ControllerPromptStyle,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let glyphs = ControllerGlyphSet::for_style(controller_style);

    let copy_block = column![
        text("重新安装游戏").size(FONT_LG).color(p.text_primary),
        text("重新安装将清理当前存储位置下的客户端资源，并从零重新下载完整游戏包（超过 90 GB）。")
            .size(FONT_NEWS)
            .color(p.text_primary),
        text("角色的本地宏、键位与界面配置保存在 Proton 兼容层文档目录中，不会被此操作删除。")
            .size(FONT_NEWS)
            .color(p.text_secondary),
        text("为防止误触，请按顺序输入下方五个按键以确认重装：")
            .size(FONT_NEWS)
            .color(p.text_primary),
    ]
    .spacing(14.0)
    .width(Length::Fill);

    let mut keys_row = row![].spacing(26.0).align_y(Alignment::Center);
    for (idx, &key) in sequence.iter().enumerate() {
        let is_matched = idx < matched_len;
        let icon = key.icon_for(controller_style, is_matched);
        let tint = if is_matched { p.accent } else { p.text_primary };

        let key_btn = button(svg_icon(icon, 32.0, 32.0, Some(tint)))
            .padding(2.0)
            .style(figma_controller_prompt_button_style(p))
            .on_press(UiMessage::ReinstallKeyPressed(key));
        keys_row = keys_row.push(key_btn);
    }

    let cancel_prompt = button(
        row![
            text("点按").size(FONT_XS).color(p.text_secondary),
            svg_icon(glyphs.menu_outline, 20.0, 20.0, Some(p.text_secondary)),
            text("取消并关闭窗口").size(FONT_XS).color(p.text_secondary),
        ]
        .spacing(4.0)
        .align_y(Alignment::Center),
    )
    .padding(Padding::from([4.0, 8.0]))
    .style(figma_controller_prompt_button_style(p))
    .on_press(UiMessage::ClosePrefOverlay);

    let card = container(
        column![
            copy_block,
            vertical_space(),
            container(keys_row)
                .width(Length::Fill)
                .align_x(Alignment::Center),
            vertical_space(),
            container(cancel_prompt)
                .width(Length::Fill)
                .align_x(Alignment::Center),
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .padding(24.0)
    .width(Length::Fixed(450.0))
    .height(Length::Fixed(380.0))
    .style(floating_modal_card_style(p));

    mouse_area(
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_theme| container::Style {
                background: Some(Background::Color(p.bg_overlay)),
                ..Default::default()
            }),
    )
    .on_press(UiMessage::SwallowModalClick)
    .into()
}

/// Handheld-friendly in-app directory path input modal (used when `gamescope` has no native GTK/Qt picker).
pub fn view_custom_storage_path_modal<'a>(
    input_value: &'a str,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let path_input = text_input("/run/media/mmcblk0p1/ffxiv 或现有客户端目录", input_value)
        .id(text_input::Id::new(PREF_CUSTOM_PATH_INPUT_ID))
        .on_input(UiMessage::CustomStoragePathInputChanged)
        .on_submit(UiMessage::SubmitCustomStoragePathModal)
        .size(FONT_NEWS)
        .padding(10.0)
        .width(Length::Fill)
        .style(figma_input_style(p, true, false));

    let cancel_btn = button(
        container(text("取消 (B)").size(FONT_NEWS).color(p.text_primary))
            .padding(Padding::from([6.0, 14.0])),
    )
    .style(focusable_outline_button(p, false, RADIUS_MD))
    .on_press(UiMessage::ClosePrefOverlay);

    let confirm_btn = button(
        container(text("确认路径").size(FONT_NEWS).color(Color::WHITE))
            .padding(Padding::from([6.0, 16.0])),
    )
    .style(figma_primary_button_style(p))
    .on_press(UiMessage::SubmitCustomStoragePathModal);

    let card = container(
        column![
            text("自定义存储路径").size(FONT_BODY).color(p.text_primary),
            text("输入已安装的《最终幻想14》目录（含 game 子目录）或用于全新安装的目标目录：")
                .size(FONT_XS)
                .color(p.text_secondary),
            path_input,
            vertical_space(),
            row![horizontal_space(), cancel_btn, confirm_btn]
                .spacing(10.0)
                .align_y(Alignment::Center),
        ]
        .spacing(12.0)
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .padding(20.0)
    .width(Length::Fixed(480.0))
    .height(Length::Fixed(224.0))
    .style(floating_modal_card_style(p));

    mouse_area(
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_theme| container::Style {
                background: Some(Background::Color(p.bg_overlay)),
                ..Default::default()
            }),
    )
    .on_press(UiMessage::SwallowModalClick)
    .into()
}

/// Scrollable Acknowledgements modal listing fonts and open-source projects used by Sharlayan.
pub fn view_acknowledgements_modal<'a>(
    base_sans_font: Font,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    let bold_font = Font {
        weight: Weight::Bold,
        ..base_sans_font
    };

    struct AckEntry {
        name: &'static str,
        license: &'static str,
        desc: &'static str,
    }
    struct AckSection {
        title: &'static str,
        entries: &'static [AckEntry],
    }

    const SECTIONS: &[AckSection] = &[
        AckSection {
            title: "字体与图标资产",
            entries: &[
                AckEntry {
                    name: "Allo",
                    license: "Josh Puckett · SIL Open Font License 1.1",
                    desc: "界面拉丁文、等宽数字与符号字形（与 Noto Sans SC 静态合成为 Sharlayan UI Sans）",
                },
                AckEntry {
                    name: "Noto Sans SC",
                    license: "Google · SIL Open Font License 1.1",
                    desc: "界面中文无衬线字形（与 Allo 静态合成为 Sharlayan UI Sans）",
                },
                AckEntry {
                    name: "Noto Serif SC",
                    license: "Google · SIL Open Font License 1.1",
                    desc: "引导页与标题衬线字体子集",
                },
                AckEntry {
                    name: "Kenney Input Prompts",
                    license: "Kenney · CC0 1.0 Universal",
                    desc: "Steam Deck / Xbox 掌机手柄按键提示图标",
                },
                AckEntry {
                    name: "Remix Icon",
                    license: "Remix Design Studio · Apache-2.0",
                    desc: "原生启动器与局域网辅助登录页图标集",
                },
            ],
        },
        AckSection {
            title: "Rust 核心与界面依赖",
            entries: &[
                AckEntry { name: "iced", license: "MIT", desc: "跨平台原生 GUI 框架与布局引擎" },
                AckEntry { name: "resvg / tiny-skia", license: "MIT / Apache-2.0", desc: "SVG 矢量图标与窗口图标光栅化" },
                AckEntry { name: "ureq", license: "MIT / Apache-2.0", desc: "同步 HTTP/TLS 客户端" },
                AckEntry { name: "serde / serde_json", license: "MIT / Apache-2.0", desc: "配置、清单与协议 JSON 序列化" },
                AckEntry { name: "x25519-dalek", license: "BSD-3-Clause", desc: "局域网辅助登录双向 ECDH 密钥协商" },
                AckEntry { name: "chacha20poly1305 / sha2 / hkdf", license: "MIT / Apache-2.0", desc: "AEAD 通道加密、密钥派生与文件校验" },
                AckEntry { name: "ring", license: "ISC / OpenSSL", desc: "底层密码学原语" },
                AckEntry { name: "qrcode", license: "MIT / Apache-2.0", desc: "叨鱼扫码与局域网配对二维码生成" },
                AckEntry { name: "image / png", license: "MIT / Apache-2.0", desc: "壁纸 Mica 烘焙与图片解码" },
                AckEntry { name: "flate2 / crc32fast / adler2", license: "MIT / Apache-2.0", desc: "补丁解压与 VCDIFF 窗口校验" },
                AckEntry { name: "zeroize / rand / base64 / libc / urlencoding", license: "MIT / Apache-2.0", desc: "敏感凭据内存清零与系统底层封装" },
            ],
        },
        AckSection {
            title: "局域网辅助登录前端 (web/lan-auth)",
            entries: &[
                AckEntry { name: "WebJSX", license: "MIT", desc: "轻量级 Web Components 响应式渲染" },
                AckEntry { name: "UnoCSS", license: "MIT", desc: "原子化 CSS 样式引擎" },
                AckEntry { name: "Remix Icon", license: "Apache-2.0", desc: "移动端界面图标集" },
                AckEntry { name: "Vite", license: "MIT", desc: "前端构建工具" },
                AckEntry { name: "Biome", license: "MIT / Apache-2.0", desc: "代码检查与格式化" },
            ],
        },
    ];

    let mut list_col = column![].spacing(12.0).width(Length::Fill);
    for (sec_idx, section) in SECTIONS.iter().enumerate() {
        if sec_idx > 0 {
            list_col = list_col.push(view_section_divider(p));
        }
        list_col = list_col.push(
            text(section.title)
                .font(bold_font)
                .size(FONT_NEWS)
                .color(p.text_primary),
        );
        for entry in section.entries {
            let entry_row = column![
                row![
                    text(entry.name).font(bold_font).size(FONT_XS).color(p.text_primary),
                    horizontal_space(),
                    text(entry.license).size(FONT_XS).color(p.text_muted),
                ]
                .spacing(8.0)
                .align_y(Alignment::Center)
                .width(Length::Fill),
                text(entry.desc).size(FONT_XS).color(p.text_secondary),
            ]
            .spacing(2.0)
            .width(Length::Fill);
            list_col = list_col.push(entry_row);
        }
    }

    list_col = list_col.push(view_section_divider(p));
    list_col = list_col.push(
        text("完整第三方声明与许可协议详见发行包内的 THIRD_PARTY_NOTICES.md。")
            .size(FONT_XS)
            .color(p.text_muted),
    );

    let scroll_list = scrollable(container(list_col).padding(Padding {
        top: 2.0,
        right: 12.0,
        bottom: 6.0,
        left: 2.0,
    }))
    .id(scrollable::Id::new(ACKNOWLEDGEMENTS_SCROLL_ID))
    .direction(scrollable::Direction::Vertical(
        scrollable::Scrollbar::new().width(6.0).scroller_width(6.0),
    ))
    .width(Length::Fill)
    .height(Length::Fill);

    let close_btn = button(
        container(text("关闭 (B)").size(FONT_NEWS).color(Color::WHITE))
            .padding(Padding::from([6.0, 18.0])),
    )
    .style(figma_primary_button_style(p))
    .on_press(UiMessage::ClosePrefOverlay);

    let card = mouse_area(
        container(
            column![
                row![
                    text("致谢").font(bold_font).size(FONT_LG).color(p.text_primary),
                    horizontal_space(),
                    text("上下键 / 右摇杆 / 滚轮滚动")
                        .size(FONT_XS)
                        .color(p.text_muted),
                ]
                .align_y(Alignment::Center)
                .width(Length::Fill),
                view_section_divider(p),
                scroll_list,
                view_section_divider(p),
                row![horizontal_space(), close_btn].align_y(Alignment::Center),
            ]
            .spacing(10.0)
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .padding(20.0)
        .width(Length::Fixed(520.0))
        .height(Length::Fixed(396.0))
        .style(floating_modal_card_style(p)),
    )
    .on_press(UiMessage::SwallowModalClick);

    mouse_area(
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_theme| container::Style {
                background: Some(Background::Color(p.bg_overlay)),
                ..Default::default()
            }),
    )
    .on_press(UiMessage::ClosePrefOverlay)
    .into()
}

/// Props for the non-dismissible blocking progress modal shown during critical background tasks
/// (storage migration, Proton prefix repair, or game integrity verification/repair).
pub struct BlockingTaskModalProps {
    pub title: &'static str,
    pub detail: String,
    pub ratio_0_to_1: Option<f32>,
    pub progress_left: String,
    pub progress_right: String,
    /// Normalized `0.0..=1.0` animation phase used when `ratio_0_to_1` is `None`.
    pub pulse_phase: f32,
}

/// Non-dismissible centered modal dialog blocking all UI/quit operations while a critical
/// disk or Proton maintenance task is in flight.
pub fn view_blocking_task_modal<'a>(
    props: BlockingTaskModalProps,
    p: PaletteTokens,
) -> Element<'a, UiMessage> {
    const CARD_W: f32 = 450.0;
    const BAR_W: f32 = CARD_W - 48.0; // `24px` padding each side

    let track = container(text(""))
        .width(Length::Fixed(BAR_W))
        .height(Length::Fixed(6.0))
        .style(move |_theme| container::Style {
            background: Some(Background::Color(p.border_strong)),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_PILL.into(),
            },
            ..Default::default()
        });

    let bar_fill: Element<'a, UiMessage> = if let Some(r) = props.ratio_0_to_1 {
        let fill_w = (BAR_W * r.clamp(0.0, 1.0)).round();
        row![
            container(text(""))
                .width(Length::Fixed(fill_w))
                .height(Length::Fixed(6.0))
                .style(move |_theme| container::Style {
                    background: Some(Background::Color(p.accent)),
                    border: Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: RADIUS_PILL.into(),
                    },
                    ..Default::default()
                }),
            horizontal_space(),
        ]
        .width(Length::Fixed(BAR_W))
        .height(Length::Fixed(6.0))
        .into()
    } else {
        let seg_w = (BAR_W * 0.30).round();
        let travel = (BAR_W - seg_w).max(0.0);
        // Smooth ping-pong sweep (`0 -> 1 -> 0`)
        let t = props.pulse_phase.rem_euclid(2.0);
        let pos = if t <= 1.0 { t } else { 2.0 - t };
        let lead_w = (travel * pos).round();
        row![
            horizontal_space().width(Length::Fixed(lead_w)),
            container(text(""))
                .width(Length::Fixed(seg_w))
                .height(Length::Fixed(6.0))
                .style(move |_theme| container::Style {
                    background: Some(Background::Color(p.accent)),
                    border: Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: RADIUS_PILL.into(),
                    },
                    ..Default::default()
                }),
            horizontal_space(),
        ]
        .width(Length::Fixed(BAR_W))
        .height(Length::Fixed(6.0))
        .into()
    };

    let progress_bar = stack![track, bar_fill]
        .width(Length::Fixed(BAR_W))
        .height(Length::Fixed(6.0));

    let pct_str = props
        .ratio_0_to_1
        .map(|r| format!("{:.0}%", (r.clamp(0.0, 1.0) * 100.0).floor()));

    let mut header_row = row![
        text(props.title).size(FONT_LG).color(p.text_primary),
        horizontal_space(),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);
    if let Some(pct) = pct_str {
        header_row = header_row.push(text(pct).size(FONT_BODY).color(p.accent_active));
    }

    let mut metrics_row = row![
        text(props.progress_left)
            .size(FONT_XS)
            .color(p.text_secondary)
            .wrapping(text::Wrapping::None),
        horizontal_space(),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);
    if !props.progress_right.is_empty() {
        metrics_row = metrics_row.push(
            text(props.progress_right)
                .size(FONT_XS)
                .color(p.text_secondary)
                .wrapping(text::Wrapping::None),
        );
    }

    let card = container(
        column![
            header_row,
            text(props.detail).size(FONT_NEWS).color(p.text_secondary),
            vertical_space(),
            column![progress_bar, metrics_row]
                .spacing(8.0)
                .width(Length::Fill),
            text("重要后台任务进行中，请勿关闭启动器或移除存储设备。")
                .size(FONT_XS)
                .color(p.text_muted),
        ]
        .spacing(12.0)
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .padding(24.0)
    .width(Length::Fixed(CARD_W))
    .height(Length::Fixed(228.0))
    .style(floating_modal_card_style(p));

    // Full-screen opaque-to-events backdrop (`mouse_area` absorbs clicks without closing!)
    mouse_area(
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_theme| container::Style {
                background: Some(Background::Color(p.bg_overlay)),
                ..Default::default()
            }),
    )
    .on_press(UiMessage::SwallowModalClick)
    .into()
}

fn floating_modal_card_style(p: PaletteTokens) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(Background::Color(p.bg_surface_alt)),
        border: Border {
            color: if p.is_dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.16)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.92)
            },
            width: 1.0,
            radius: RADIUS_MD.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(
                15.0 / 255.0,
                23.0 / 255.0,
                42.0 / 255.0,
                if p.is_dark { 0.56 } else { 0.28 },
            ),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 18.0,
        },
        ..Default::default()
    }
}
