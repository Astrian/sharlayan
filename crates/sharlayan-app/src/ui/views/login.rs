//! YouTube-TV style two-column Login Screen (`ui/views/login.rs`).
//!
//! Left column:
//!   1. `叨鱼扫码登录`
//!   2. `手机浏览器登录`
//!      ── divider ──
//!   3. `使用掌机登录`
//!
//! Right column dynamically reflects the active left item!

use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, image, row, rule, text,
    text_input, vertical_space,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::ui::focus::{FocusId, LoginRailItem};
use crate::ui::theme::{
    card_style, focusable_ghost_button, focusable_outline_button, primary_cta_button,
    sas_box_style, styled_text_input, PaletteTokens, FONT_BODY, FONT_LG, FONT_MD, FONT_SAS,
    FONT_SM, FONT_XL, FONT_XS, RADIUS_LG, RADIUS_MD, RADIUS_SM,
};
use crate::ui::views::{controller_badge, UiMessage};

pub struct LoginViewProps<'a> {
    pub palette: PaletteTokens,
    pub focus: FocusId,
    pub active_rail: LoginRailItem,
    pub area_name: &'a str,

    // Mode 0: Daoyu QR
    pub daoyu_qr_image: Option<&'a image::Handle>,
    pub daoyu_status_text: &'a str,
    pub daoyu_expired: bool,

    // Mode 1: Mobile Browser LAN v2
    pub lan_qr_image: Option<&'a image::Handle>,
    pub lan_url: &'a str,
    pub lan_sas_code: Option<&'a str>,
    pub lan_stage_text: &'a str,
    pub lan_ttl_secs: u64,

    // Mode 2: Handheld Local Form
    pub local_account: &'a str,
    pub local_secret: &'a str,
    pub local_secondary_mode: bool,
    pub local_secondary_prompt: &'a str,
    pub local_submitting: bool,
    pub local_error: &'a str,
}

pub const LOGIN_ACCOUNT_INPUT_ID: &str = "sharlayan-login-account-input";
pub const LOGIN_SECRET_INPUT_ID: &str = "sharlayan-login-secret-input";

pub fn view_login<'a>(props: LoginViewProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;

    let left_rail = column![
        row![
            container(text("S").size(FONT_MD).color(Color::WHITE))
                .width(34.0)
                .height(34.0)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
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
                text("SHARLAYAN · 萨雷安").size(FONT_XS).color(p.text_muted),
                text("登录最终幻想 XIV").size(FONT_XL).color(p.text_primary),
            ]
            .spacing(2),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
        text(format!(
            "目标大区：{} · 支持双二维码免键盘安全登录",
            props.area_name
        ))
        .size(FONT_SM)
        .color(p.text_secondary),
        vertical_space().height(4.0),
        rail_option_button(
            p,
            LoginRailItem::DaoyuQr,
            "叨鱼扫码登录",
            "使用官方「叨鱼」App 扫描二维码一键登录",
            props.active_rail == LoginRailItem::DaoyuQr,
            props.focus == FocusId::LoginRail(LoginRailItem::DaoyuQr),
        ),
        rail_option_button(
            p,
            LoginRailItem::MobileBrowser,
            "手机浏览器登录",
            "手机扫码自动尝试一键推送，支持密码填充与动态码",
            props.active_rail == LoginRailItem::MobileBrowser,
            props.focus == FocusId::LoginRail(LoginRailItem::MobileBrowser),
        ),
        container(horizontal_rule(1).style(move |_| rule::Style {
            color: p.border_subtle,
            width: 1,
            radius: 0.0.into(),
            fill_mode: rule::FillMode::Full,
        }))
        .padding(Padding::from([4.0, 4.0])),
        rail_option_button(
            p,
            LoginRailItem::LocalHandheld,
            "使用掌机登录",
            "在当前掌机上直接输入通行证账号与密码/动态码",
            props.active_rail == LoginRailItem::LocalHandheld,
            props.focus == FocusId::LoginRail(LoginRailItem::LocalHandheld),
        ),
        vertical_space(),
        row![
            controller_badge(p, "十字键", false),
            text("切换方式").size(FONT_XS).color(p.text_muted),
            horizontal_space().width(10.0),
            controller_badge(p, "A", false),
            text("确认 / 刷新").size(FONT_XS).color(p.text_muted),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    ]
    .spacing(8)
    .width(Length::Fixed(410.0))
    .height(Length::Fill);

    let right_panel: Element<'a, UiMessage> = match props.active_rail {
        LoginRailItem::DaoyuQr => view_daoyu_qr_panel(&props),
        LoginRailItem::MobileBrowser => view_lan_browser_panel(&props),
        LoginRailItem::LocalHandheld => view_local_form_panel(&props),
    };

    container(
        row![
            container(left_rail)
                .padding(22.0)
                .height(Length::Fill)
                .style(card_style(p, RADIUS_LG)),
            container(right_panel)
                .padding(24.0)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(card_style(p, RADIUS_LG)),
        ]
        .spacing(18)
        .height(Length::Fill),
    )
    .padding(18.0)
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn rail_option_button<'a>(
    p: PaletteTokens,
    item: LoginRailItem,
    title: &'a str,
    subtitle: &'a str,
    selected: bool,
    focused: bool,
) -> Element<'a, UiMessage> {
    let title_color = if selected { p.accent_active } else { p.text_primary };
    let body = column![
        row![
            text(title).size(FONT_MD).color(title_color),
            horizontal_space(),
            if selected {
                text("●").size(FONT_SM).color(p.accent)
            } else {
                text("").size(FONT_SM)
            }
        ]
        .align_y(Alignment::Center),
        text(subtitle).size(FONT_XS).color(p.text_secondary),
    ]
    .spacing(4);

    button(body)
        .padding(Padding::from([11.0, 14.0]))
        .width(Length::Fill)
        .style(focusable_ghost_button(p, focused, selected, RADIUS_MD))
        .on_press(UiMessage::SelectLoginRail(item))
        .into()
}

fn view_daoyu_qr_panel<'a>(props: &LoginViewProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;
    let qr_box: Element<'a, UiMessage> = if let Some(handle) = props.daoyu_qr_image {
        container(
            image(handle.clone())
                .width(204.0)
                .height(204.0),
        )
        .padding(12.0)
        .style(card_style(PaletteTokens::light(), RADIUS_MD))
        .into()
    } else {
        container(
            text("正在获取二维码...")
                .size(FONT_BODY)
                .color(p.text_muted),
        )
        .width(228.0)
        .height(228.0)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(card_style(p, RADIUS_MD))
        .into()
    };

    let mut col = column![
        text("打开手机「叨鱼」App 扫码")
            .size(FONT_LG)
            .color(p.text_primary),
        qr_box,
        text(props.daoyu_status_text)
            .size(FONT_BODY)
            .color(if props.daoyu_expired {
                p.warning
            } else {
                p.text_secondary
            }),
    ]
    .spacing(12)
    .align_x(Alignment::Center);

    if props.daoyu_expired {
        col = col.push(
            button(
                row![
                    controller_badge(p, "A", true),
                    text("重新获取二维码").size(FONT_BODY),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding(Padding::from([10.0, 20.0]))
            .style(primary_cta_button(p, true, RADIUS_MD))
            .on_press(UiMessage::RefreshDaoyuQr),
        );
    }
    col.into()
}

fn view_lan_browser_panel<'a>(props: &LoginViewProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;

    // Once phone completes ECDH handshake, display the prominent 4-digit SAS confirmation card!
    if let Some(sas) = props.lan_sas_code {
        return column![
            text("核对手机端安全确认码")
                .size(FONT_LG)
                .color(p.text_primary),
            text("请确认手机网页上显示的 4 位验证码与下方一致，并在手机上继续操作")
                .size(FONT_SM)
                .color(p.text_secondary),
            container(text(sas).size(FONT_SAS).color(p.warning))
                .width(300.0)
                .padding(Padding::from([22.0, 24.0]))
                .align_x(Alignment::Center)
                .style(sas_box_style(p)),
            text(props.lan_stage_text)
                .size(FONT_BODY)
                .color(p.accent_active),
            text(format!(
                "端到端公钥加密连接 · 有效剩余 {} 秒",
                props.lan_ttl_secs
            ))
            .size(FONT_XS)
            .color(p.text_muted),
        ]
        .spacing(16)
        .align_x(Alignment::Center)
        .into();
    }

    let qr_box: Element<'a, UiMessage> = if let Some(handle) = props.lan_qr_image {
        container(
            image(handle.clone())
                .width(204.0)
                .height(204.0),
        )
        .padding(12.0)
        .style(card_style(PaletteTokens::light(), RADIUS_MD))
        .into()
    } else {
        container(text("正在开启局域网加密通道...").size(FONT_BODY).color(p.text_muted))
            .width(228.0)
            .height(228.0)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(card_style(p, RADIUS_MD))
            .into()
    };

    let display_host = props
        .lan_url
        .split('#')
        .next()
        .unwrap_or(props.lan_url);

    column![
        text("使用手机系统相机扫描二维码")
            .size(FONT_LG)
            .color(p.text_primary),
        qr_box,
        text(props.lan_stage_text)
            .size(FONT_BODY)
            .color(p.text_secondary),
        text(format!(
            "{display_host}  ·  剩余 {}s（移开此项自动销毁监听）",
            props.lan_ttl_secs
        ))
        .size(FONT_XS)
        .color(p.text_muted),
        button(
            row![
                controller_badge(p, "A", false),
                text("刷新配对二维码").size(FONT_SM),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding(Padding::from([8.0, 16.0]))
        .style(focusable_outline_button(p, false, RADIUS_SM))
        .on_press(UiMessage::RefreshLanQr),
    ]
    .spacing(10)
    .align_x(Alignment::Center)
    .into()
}

fn view_local_form_panel<'a>(props: &LoginViewProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;
    let acc_focused = props.focus == FocusId::LoginFormAccount;
    let sec_focused = props.focus == FocusId::LoginFormSecret;
    let btn_focused = props.focus == FocusId::LoginFormSubmit;

    let title_str = if props.local_secondary_mode {
        "额外安全验证"
    } else {
        "使用掌机输入登录"
    };
    let subtitle_str = if props.local_secondary_mode {
        props.local_secondary_prompt
    } else {
        "自动识别 6 位字母/数字叨鱼动态密码与静态密码（聚焦输入框按 A 可唤起 Steam 软键盘）"
    };

    let account_input = text_input("手机号、邮箱或盛趣通行证", props.local_account)
        .id(text_input::Id::new(LOGIN_ACCOUNT_INPUT_ID))
        .on_input(UiMessage::LocalAccountChanged)
        .on_submit(UiMessage::FocusLocalInput(FocusId::LoginFormSecret))
        .padding(12.0)
        .size(FONT_BODY)
        .style(styled_text_input(p, acc_focused));

    let secret_placeholder = if props.local_secondary_mode {
        "请输入叨鱼 6 位动态密码"
    } else {
        "6 位叨鱼动态密码 或 静态密码"
    };
    let secret_input = text_input(secret_placeholder, props.local_secret)
        .id(text_input::Id::new(LOGIN_SECRET_INPUT_ID))
        .secure(!props.local_secondary_mode)
        .on_input(UiMessage::LocalSecretChanged)
        .on_submit(UiMessage::SubmitLocalForm)
        .padding(12.0)
        .size(FONT_BODY)
        .style(styled_text_input(p, sec_focused));

    let mut form = column![
        text(title_str).size(FONT_LG).color(p.text_primary),
        text(subtitle_str).size(FONT_SM).color(p.text_secondary),
    ]
    .spacing(14)
    .width(Length::Fixed(460.0));

    if !props.local_secondary_mode {
        form = form.push(
            column![
                text("盛趣通行证").size(FONT_SM).color(p.text_secondary),
                account_input,
            ]
            .spacing(6),
        );
    }

    form = form.push(
        column![
            text(if props.local_secondary_mode {
                "安全验证动态码"
            } else {
                "动态密码 / 静态密码"
            })
            .size(FONT_SM)
            .color(p.text_secondary),
            secret_input,
        ]
        .spacing(6),
    );

    if !props.local_error.is_empty() {
        form = form.push(
            container(text(props.local_error).size(FONT_SM).color(p.danger))
                .padding(Padding::from([10.0, 12.0]))
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(p.danger_soft_bg)),
                    border: Border {
                        color: p.danger,
                        width: 1.0,
                        radius: RADIUS_SM.into(),
                    },
                    ..Default::default()
                }),
        );
    }

    let mut action_row = row![].spacing(12).align_y(Alignment::Center);
    if props.local_secondary_mode {
        action_row = action_row.push(
            button(text("返回重输密码").size(FONT_SM))
                .padding(Padding::from([12.0, 16.0]))
                .style(focusable_outline_button(p, false, RADIUS_MD))
                .on_press(UiMessage::BackFromSecondaryOtp),
        );
    }
    action_row = action_row.push(horizontal_space());

    let submit_btn = button(
        row![
            controller_badge(p, "A", true),
            text(if props.local_submitting {
                "正在验证..."
            } else {
                "完成登录"
            })
            .size(FONT_MD),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding(Padding::from([12.0, 26.0]))
    .style(primary_cta_button(p, btn_focused, RADIUS_MD));

    let submit_btn = if props.local_submitting {
        submit_btn
    } else {
        submit_btn.on_press(UiMessage::SubmitLocalForm)
    };
    action_row = action_row.push(submit_btn);

    form.push(action_row).into()
}
