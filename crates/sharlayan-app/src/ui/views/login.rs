//! Figma `960 × 540` (`@2x`) First-Run Disclaimer (`Good-to-know`) & Login Screen (`ui/views/login.rs`).
//!
//! Implements all 11 Figma frames from `sharlayan`:
//! - `18:186`: `Good-to-know` (`使用前须知`)
//! - `2:3` & `27:37`: `叨鱼 app 扫码` (QR code & `需在叨鱼中确认`)
//! - `26:1222`, `26:1620`, `26:2099`: `手机浏览器登录` (QR code, 4-digit SAS `安全验证`, `在手机上继续`)
//! - `26:2164`/`26:2610`, `30:2663`, `30:2781`, `30:2910`: `虚拟键盘登录` (Account safe-zone step,
//!   Daoyu push confirm + `改为使用密码`, Password/OTP safe-zone step, and `无法登录` risk-control notice).

use iced::font::Weight;
use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, image, mouse_area, rich_text,
    row, rule, span, stack, text, text_input, vertical_space,
};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Font, Length, Padding, Shadow,
};

use crate::ui::focus::{FocusId, LocalWizardStep, LoginRailItem};
use crate::ui::gamepad::GamepadAction;
use crate::ui::theme::{
    figma_controller_prompt_button_style, figma_input_style, figma_primary_button_style,
    figma_rail_item_style, figma_sas_digit_box_style, with_focus_outline, PaletteTokens,
    FOCUS_OUTLINE_BLEED, FONT_BODY, FONT_LG, FONT_SANS_ITALIC, FONT_SAS, FONT_SERIF_BOLD, FONT_XL,
    FONT_XS, RADIUS_MD,
};
use crate::ui::views::{svg_icon, SvgIcon, UiMessage};

pub const LOGIN_WIZARD_INPUT_ID: &str = "sharlayan-login-wizard-input";

pub struct GoodToKnowProps<'a> {
    pub palette: PaletteTokens,
    pub base_sans_font: Font,
    pub focus: FocusId,
    pub bg_image: Option<&'a image::Handle>,
}

pub struct LoginViewProps<'a> {
    pub palette: PaletteTokens,
    pub base_sans_font: Font,
    pub focus: FocusId,
    pub active_rail: LoginRailItem,
    pub bg_image: Option<&'a image::Handle>,

    // Mode 0: Daoyu QR (`2:3` -> `27:37`)
    pub daoyu_qr_image: Option<&'a image::Handle>,
    pub daoyu_scanned_pending_confirm: bool,
    pub daoyu_expired: bool,
    pub daoyu_status_text: &'a str,

    // Mode 1: Mobile Browser LAN v2 (`26:1222` -> `26:1620` -> `26:2099`)
    pub lan_qr_image: Option<&'a image::Handle>,
    pub lan_sas_code: Option<&'a str>,
    pub lan_sas_confirmed: bool,
    pub lan_error_or_expired: bool,
    pub lan_stage_text: &'a str,

    // Mode 2: Handheld Virtual Keyboard Wizard (`26:2164` -> `30:2663` -> `30:2781` -> `30:2910`)
    pub wizard_step: LocalWizardStep,
    pub local_account: &'a str,
    pub local_secret: &'a str,
    pub local_submitting: bool,
    pub local_error: &'a str,
}

/// Renders the `18:186` `Good-to-know` (`使用前须知`) first-launch notice screen.
pub fn view_good_to_know<'a>(props: GoodToKnowProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;
    let bold_sans = Font {
        weight: Weight::Bold,
        ..props.base_sans_font
    };
    let btn_focused = props.focus == FocusId::DisclaimerAccept;

    let accept_btn = with_focus_outline(
        button(text("了解，不再提示").size(FONT_BODY).color(Color::WHITE))
            .padding(Padding::from([8.0, 24.0]))
            .style(figma_primary_button_style(p))
            .on_press(UiMessage::AcceptDisclaimer),
        p,
        btn_focused,
        RADIUS_MD,
    );

    let text_inset = Padding {
        top: 0.0,
        right: FOCUS_OUTLINE_BLEED,
        bottom: 0.0,
        left: FOCUS_OUTLINE_BLEED,
    };

    let body_col = column![
        container(
            column![
                text("使用前须知")
                    .font(FONT_SERIF_BOLD)
                    .size(FONT_XL)
                    .color(p.text_primary),
                text("Sharlayan 是一款用于《最终幻想 XIV》中国服务器的第三方启动器。")
                    .size(FONT_BODY)
                    .color(p.text_primary),
                text("虽然 Sharlayan 尽可能在开发过程中遵循（模拟）官方启动器的行为、保持游戏进程完整，也不会主动注入插件、外挂等作弊工具，但使用第三方启动器并非游戏用户协议中允许的行为。")
                    .size(FONT_BODY)
                    .color(p.text_primary),
                rich_text![
                    span("这代表使用 Sharlayan 会有潜在的账号封禁风险。").font(bold_sans),
                    span("请你在充分了解上述风险的情况下，酌情考虑是否继续使用。"),
                ]
                .size(FONT_BODY)
                .color(p.text_primary),
                text("怕就别开，开就别怕。")
                    .font(FONT_SANS_ITALIC)
                    .size(FONT_BODY)
                    .color(p.text_primary),
            ]
            .spacing(18.0)
            .width(Length::Fixed(521.0)),
        )
        .padding(text_inset),
        vertical_space().height(18.0 - FOCUS_OUTLINE_BLEED),
        accept_btn,
    ]
    .spacing(0.0)
    .width(Length::Fixed(521.0 + FOCUS_OUTLINE_BLEED * 2.0));

    let fg_layer = container(body_col)
        .padding(Padding {
            top: 110.0,
            right: 0.0,
            bottom: 0.0,
            left: 219.0 - FOCUS_OUTLINE_BLEED,
        })
        .width(Length::Fill)
        .height(Length::Fill);

    render_with_m_def_backdrop(p, props.bg_image, fg_layer.into())
}

/// Renders the `960 × 540` borderless two-column Login screen with dynamic bottom-right gamepad prompts.
pub fn view_login<'a>(props: LoginViewProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;

    // 1. Left Column (`left: 32, top: 80, width: 320`, compensated by 4px for focus outline bleed)
    let header_block = container(
        column![
            text("开始使用")
                .font(FONT_SERIF_BOLD)
                .size(FONT_XL)
                .color(p.text_primary),
            text("使用盛趣通行证登录，开启艾欧泽亚旅程。")
                .size(FONT_BODY)
                .color(p.text_primary),
        ]
        .spacing(8.0)
        .width(Length::Fixed(320.0)),
    )
    .padding(Padding::from([0.0, FOCUS_OUTLINE_BLEED]));

    let item_daoyu = view_rail_method_item(
        p,
        LoginRailItem::DaoyuQr,
        SvgIcon::PhoneLockLine,
        "叨鱼 app 扫码",
        props.active_rail == LoginRailItem::DaoyuQr,
        props.focus == FocusId::LoginRail(LoginRailItem::DaoyuQr),
    );
    let item_lan = view_rail_method_item(
        p,
        LoginRailItem::MobileBrowser,
        SvgIcon::QrScanLine,
        "手机浏览器登录",
        props.active_rail == LoginRailItem::MobileBrowser,
        props.focus == FocusId::LoginRail(LoginRailItem::MobileBrowser),
    );
    let divider = container(
        horizontal_rule(1).style(move |_theme| rule::Style {
            color: p.border_strong,
            width: 1,
            radius: 0.0.into(),
            fill_mode: rule::FillMode::Full,
        }),
    )
    .width(Length::Fixed(320.0 + FOCUS_OUTLINE_BLEED * 2.0))
    .padding(Padding::from([0.0, FOCUS_OUTLINE_BLEED]));

    let item_keyboard = view_rail_method_item(
        p,
        LoginRailItem::LocalHandheld,
        SvgIcon::KeyboardBoxLine,
        "虚拟键盘登录",
        props.active_rail == LoginRailItem::LocalHandheld,
        props.focus == FocusId::LoginRail(LoginRailItem::LocalHandheld),
    );

    // Visual spacing between 44px rail pills is 16px (`4px` bleed + `8px` space + `4px` bleed = `16px`).
    let methods_list = column![
        item_daoyu,
        vertical_space().height(16.0 - FOCUS_OUTLINE_BLEED * 2.0),
        item_lan,
        vertical_space().height(16.0 - FOCUS_OUTLINE_BLEED),
        divider,
        vertical_space().height(16.0 - FOCUS_OUTLINE_BLEED),
        item_keyboard,
    ]
    .spacing(0.0)
    .width(Length::Fixed(320.0 + FOCUS_OUTLINE_BLEED * 2.0));

    let left_col = container(
        column![
            header_block,
            vertical_space().height(60.0 - FOCUS_OUTLINE_BLEED),
            methods_list,
        ]
        .spacing(0.0),
    )
    .padding(Padding {
        top: 80.0,
        right: 0.0,
        bottom: 0.0,
        left: 32.0 - FOCUS_OUTLINE_BLEED,
    });

    // 2. Right Column (`left: 478, width: 357`, compensated by 4px for focus outline bleed)
    let right_col = match props.active_rail {
        LoginRailItem::DaoyuQr => view_daoyu_right_column(&props),
        LoginRailItem::MobileBrowser => view_lan_right_column(&props),
        LoginRailItem::LocalHandheld => view_wizard_right_column(&props),
    };

    // Gap from Left outer edge (`28 + 328 = 356`) to Right outer edge (`478 - 4 = 474`) = `118.0`
    let upper_body = row![
        left_col,
        horizontal_space().width(478.0 - 32.0 - 320.0 - FOCUS_OUTLINE_BLEED * 2.0),
        right_col,
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    // 3. Bottom Controller Prompt Bar (`top: 492, height: 48, width: 960`)
    let prompt_bar = view_controller_prompt_bar(&props);

    let fg_layer = column![upper_body, prompt_bar]
        .width(Length::Fill)
        .height(Length::Fill);

    render_with_m_def_backdrop(p, props.bg_image, fg_layer.into())
}

fn render_with_m_def_backdrop<'a>(
    p: PaletteTokens,
    bg_image: Option<&'a image::Handle>,
    foreground: Element<'a, UiMessage>,
) -> Element<'a, UiMessage> {
    if let Some(handle) = bg_image {
        if !p.is_dark {
            let bg = image(handle.clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Cover);
            return container(stack![bg, foreground].width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(p.bg_app)),
                    text_color: Some(p.text_primary),
                    ..Default::default()
                })
                .into();
        }
    }

    container(foreground)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(p.bg_app)),
            text_color: Some(p.text_primary),
            ..Default::default()
        })
        .into()
}

fn view_rail_method_item<'a>(
    p: PaletteTokens,
    item: LoginRailItem,
    icon: SvgIcon,
    label: &'a str,
    selected: bool,
    focused: bool,
) -> Element<'a, UiMessage> {
    let fg_color = if selected {
        Color::WHITE
    } else {
        p.text_primary
    };

    let inner_btn = button(
        row![
            svg_icon(icon, 24.0, 24.0, Some(fg_color)),
            text(label).size(FONT_BODY).color(fg_color),
        ]
        .spacing(8.0)
        .align_y(Alignment::Center),
    )
    .padding(Padding::from([10.0, 12.0]))
    .width(Length::Fixed(320.0))
    .height(Length::Fixed(44.0))
    .style(figma_rail_item_style(p, selected))
    .on_press(UiMessage::SelectLoginRail(item));

    with_focus_outline(inner_btn, p, focused, RADIUS_MD)
}

fn view_daoyu_right_column<'a>(props: &LoginViewProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;

    // Frame `27:37`: `Login - Daoyu scan confirmation` (`top: 148, width: 357`)
    if props.daoyu_scanned_pending_confirm {
        let content = column![
            svg_icon(SvgIcon::DaoyuConfirmPhone, 96.0, 96.0, None),
            column![
                text("需在叨鱼中确认")
                    .font(FONT_SERIF_BOLD)
                    .size(FONT_LG)
                    .color(p.text_primary)
                    .align_x(Alignment::Center)
                    .width(Length::Fill),
                text("请在确保登录细节无误后确认登录")
                    .size(FONT_BODY)
                    .color(p.text_primary)
                    .align_x(Alignment::Center)
                    .width(Length::Fill),
            ]
            .spacing(8.0)
            .align_x(Alignment::Center)
            .width(Length::Fixed(357.0)),
        ]
        .spacing(24.0)
        .align_x(Alignment::Center)
        .width(Length::Fixed(357.0));

        return container(content)
            .padding(Padding {
                top: 148.0,
                right: FOCUS_OUTLINE_BLEED,
                bottom: 0.0,
                left: FOCUS_OUTLINE_BLEED,
            })
            .into();
    }

    // Frame `2:3`: `Login - Daoyu QR code` (`top: 120, width: 357`)
    let qr_card = view_qr_card_256(
        p,
        props.daoyu_qr_image,
        props.daoyu_expired,
        props.daoyu_status_text,
        UiMessage::RefreshDaoyuQr,
    );

    let content = column![
        qr_card,
        text("在手机上打开「叨鱼」app，点击「百宝箱」页面右上角的扫码按钮")
            .size(FONT_XS)
            .color(p.text_primary)
            .align_x(Alignment::Center)
            .width(Length::Fill),
        text("需安装「叨鱼」app 并绑定盛趣通行证")
            .size(FONT_XS)
            .color(p.text_primary)
            .align_x(Alignment::Center)
            .width(Length::Fill),
    ]
    .spacing(12.0)
    .align_x(Alignment::Center)
    .width(Length::Fixed(357.0));

    container(content)
        .padding(Padding {
            top: 120.0,
            right: FOCUS_OUTLINE_BLEED,
            bottom: 0.0,
            left: FOCUS_OUTLINE_BLEED,
        })
        .into()
}

fn view_lan_right_column<'a>(props: &LoginViewProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;

    // Frame `26:2099`: `Login - Phone browser await` (`top: 180, width: 357`)
    if props.lan_sas_confirmed {
        let content = column![
            svg_icon(SvgIcon::LanAwaitHourglass, 96.0, 96.0, None),
            text("在手机上继续")
                .font(FONT_SERIF_BOLD)
                .size(FONT_XL)
                .color(p.text_primary)
                .align_x(Alignment::Center)
                .width(Length::Fill),
            text("请根据手机上的提示，完成登录操作")
                .size(FONT_BODY)
                .color(p.text_primary)
                .align_x(Alignment::Center)
                .width(Length::Fill),
        ]
        .spacing(16.0)
        .align_x(Alignment::Center)
        .width(Length::Fixed(357.0));

        return container(content)
            .padding(Padding {
                top: 180.0,
                right: FOCUS_OUTLINE_BLEED,
                bottom: 0.0,
                left: FOCUS_OUTLINE_BLEED,
            })
            .into();
    }

    // Frame `26:1620`: `Login - Phone browser verification code` (`top: 180, width: 357`)
    if let Some(sas) = props.lan_sas_code {
        let mut digits_row = row![].spacing(12.0).align_y(Alignment::Center);
        for ch in sas.chars().take(4) {
            let box_el = container(
                text(ch.to_string())
                    .size(FONT_SAS)
                    .line_height(1.0)
                    .color(p.badge_text),
            )
            .width(Length::Fixed(60.0))
            .height(Length::Fixed(85.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(figma_sas_digit_box_style(p));
            digits_row = digits_row.push(box_el);
        }

        let content = column![
            digits_row,
            text("安全验证")
                .font(FONT_SERIF_BOLD)
                .size(FONT_XL)
                .color(p.text_primary)
                .align_x(Alignment::Center)
                .width(Length::Fill),
            text("请确认相同验证码已在手机上显示")
                .size(FONT_BODY)
                .color(p.text_primary)
                .align_x(Alignment::Center)
                .width(Length::Fill),
            text("此步骤用于确认你的手机与此设备间连接是安全的")
                .size(FONT_BODY)
                .color(p.text_primary)
                .align_x(Alignment::Center)
                .width(Length::Fill),
        ]
        .spacing(16.0)
        .align_x(Alignment::Center)
        .width(Length::Fixed(357.0));

        return container(content)
            .padding(Padding {
                top: 180.0,
                right: FOCUS_OUTLINE_BLEED,
                bottom: 0.0,
                left: FOCUS_OUTLINE_BLEED,
            })
            .into();
    }

    // Frame `26:1222`: `Login - Phone browser QR code` (`top: 120, width: 357`)
    let qr_card = view_qr_card_256(
        p,
        props.lan_qr_image,
        props.lan_error_or_expired,
        props.lan_stage_text,
        UiMessage::RefreshLanQr,
    );

    let content = column![
        qr_card,
        text("在手机上打开浏览器或相机 app，对准二维码并确认跳转")
            .size(FONT_XS)
            .color(p.text_primary)
            .align_x(Alignment::Center)
            .width(Length::Fill),
        text("请确保手机与这台设备在同一网络，不要使用微信扫描此二维码")
            .size(FONT_XS)
            .color(p.text_primary)
            .align_x(Alignment::Center)
            .width(Length::Fill),
    ]
    .spacing(12.0)
    .align_x(Alignment::Center)
    .width(Length::Fixed(357.0));

    container(content)
        .padding(Padding {
            top: 120.0,
            right: FOCUS_OUTLINE_BLEED,
            bottom: 0.0,
            left: FOCUS_OUTLINE_BLEED,
        })
        .into()
}

fn view_wizard_right_column<'a>(props: &LoginViewProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;
    let semibold_sans = Font {
        weight: Weight::Semibold,
        ..props.base_sans_font
    };
    let input_focused = props.focus == FocusId::LoginFormInput;
    let btn_focused = props.focus == FocusId::LoginFormSubmit;
    let has_error = !props.local_error.is_empty();

    match props.wizard_step {
        // Frames `26:2164` & `26:2610`: Safe-zone `top: 120, width: 357` across all states
        LocalWizardStep::AccountInput => {
            let acc_input = mouse_area(
                text_input("手机号、邮箱或个性账号", props.local_account)
                    .id(text_input::Id::new(LOGIN_WIZARD_INPUT_ID))
                    .on_input(UiMessage::LocalAccountChanged)
                    .on_submit(UiMessage::SubmitLocalForm)
                    .padding(Padding::from([5.0, 8.0]))
                    .size(FONT_BODY)
                    .width(Length::Fixed(357.0))
                    .style(figma_input_style(p, input_focused, has_error)),
            )
            .on_release(UiMessage::PointerFocusedInput);

            let outlined_input = with_focus_outline(acc_input, p, input_focused, RADIUS_MD);

            let next_btn_inner = button(
                text(if props.local_submitting {
                    "检查中..."
                } else {
                    "下一步"
                })
                .size(FONT_BODY)
                .color(Color::WHITE),
            )
            .padding(Padding::from([8.0, 24.0]))
            .style(figma_primary_button_style(p));
            let next_btn_inner = if props.local_submitting {
                next_btn_inner
            } else {
                next_btn_inner.on_press(UiMessage::SubmitLocalForm)
            };
            let outlined_btn = with_focus_outline(next_btn_inner, p, btn_focused, RADIUS_MD);

            let mut col = column![outlined_input]
                .spacing(0.0)
                .width(Length::Fixed(357.0 + FOCUS_OUTLINE_BLEED * 2.0));

            if has_error {
                // Error tooltip aligned to the exact 8px placeholder left margin (`4px` bleed + `8px`)
                col = col.push(
                    container(text(props.local_error).size(FONT_XS).color(p.danger)).padding(
                        Padding {
                            top: 6.0 - FOCUS_OUTLINE_BLEED,
                            right: FOCUS_OUTLINE_BLEED,
                            bottom: 4.0,
                            left: FOCUS_OUTLINE_BLEED + 8.0,
                        },
                    ),
                );
            } else {
                col = col.push(vertical_space().height(12.0 - FOCUS_OUTLINE_BLEED));
            }

            col = col.push(
                container(
                    column![
                        text("还没有盛趣通行证？")
                            .font(semibold_sans)
                            .size(FONT_XS)
                            .color(p.text_primary),
                        text("请在其他设备上前往 register.u.sdo.com 创建盛趣通行证。")
                            .size(FONT_XS)
                            .color(p.text_primary),
                    ]
                    .spacing(2.0)
                    .width(Length::Fixed(357.0)),
                )
                .padding(Padding::from([0.0, FOCUS_OUTLINE_BLEED])),
            );
            col = col.push(vertical_space().height(12.0 - FOCUS_OUTLINE_BLEED));
            col = col.push(outlined_btn);

            container(col)
                .padding(Padding {
                    top: 120.0 - FOCUS_OUTLINE_BLEED,
                    right: 0.0,
                    bottom: 0.0,
                    left: 0.0,
                })
                .into()
        }

        // Frame `30:2663`: `Login - Softkeyboard login daoyu confirm` (`top: 120, width: 357`)
        LocalWizardStep::DaoyuPushConfirm => {
            let switch_btn = with_focus_outline(
                button(text("改为使用密码").size(FONT_BODY).color(Color::WHITE))
                    .padding(Padding::from([8.0, 24.0]))
                    .style(figma_primary_button_style(p))
                    .on_press(UiMessage::SwitchPushToPassword),
                p,
                btn_focused,
                RADIUS_MD,
            );

            let content = column![
                svg_icon(SvgIcon::DaoyuConfirmPhone, 96.0, 96.0, None),
                vertical_space().height(24.0),
                column![
                    text("在叨鱼中确认")
                        .font(FONT_SERIF_BOLD)
                        .size(FONT_LG)
                        .color(p.text_primary)
                        .align_x(Alignment::Center)
                        .width(Length::Fill),
                    text("一个登录请求已通过叨鱼 app 发往你的手机")
                        .size(FONT_BODY)
                        .color(p.text_primary)
                        .align_x(Alignment::Center)
                        .width(Length::Fill),
                    text("请从叨鱼中确认登录")
                        .size(FONT_BODY)
                        .color(p.text_primary)
                        .align_x(Alignment::Center)
                        .width(Length::Fill),
                ]
                .spacing(8.0)
                .align_x(Alignment::Center)
                .width(Length::Fixed(357.0)),
                vertical_space().height(24.0 - FOCUS_OUTLINE_BLEED),
                switch_btn,
            ]
            .spacing(0.0)
            .align_x(Alignment::Center)
            .width(Length::Fixed(357.0 + FOCUS_OUTLINE_BLEED * 2.0));

            container(content)
                .padding(Padding {
                    top: 120.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: 0.0,
                })
                .into()
        }

        // Frame `30:2781`: `Login - Softkeyboard password` (Safe-zone `top: 120, width: 357`)
        LocalWizardStep::PasswordInput => {
            let pwd_input = mouse_area(
                text_input("动态密码或静态密码", props.local_secret)
                    .id(text_input::Id::new(LOGIN_WIZARD_INPUT_ID))
                    .secure(true)
                    .on_input(UiMessage::LocalSecretChanged)
                    .on_submit(UiMessage::SubmitLocalForm)
                    .padding(Padding::from([5.0, 8.0]))
                    .size(FONT_BODY)
                    .width(Length::Fixed(357.0))
                    .style(figma_input_style(p, input_focused, has_error)),
            )
            .on_release(UiMessage::PointerFocusedInput);

            let outlined_input = with_focus_outline(pwd_input, p, input_focused, RADIUS_MD);

            let login_btn_inner = button(
                text(if props.local_submitting {
                    "登录中..."
                } else {
                    "登录"
                })
                .size(FONT_BODY)
                .color(Color::WHITE),
            )
            .padding(Padding::from([8.0, 24.0]))
            .style(figma_primary_button_style(p));
            let login_btn_inner = if props.local_submitting {
                login_btn_inner
            } else {
                login_btn_inner.on_press(UiMessage::SubmitLocalForm)
            };
            let outlined_btn = with_focus_outline(login_btn_inner, p, btn_focused, RADIUS_MD);

            let mut col = column![outlined_input]
                .spacing(0.0)
                .width(Length::Fixed(357.0 + FOCUS_OUTLINE_BLEED * 2.0));

            if has_error {
                // Error tooltip aligned to the exact 8px placeholder left margin (`4px` bleed + `8px`)
                col = col.push(
                    container(text(props.local_error).size(FONT_XS).color(p.danger)).padding(
                        Padding {
                            top: 6.0 - FOCUS_OUTLINE_BLEED,
                            right: FOCUS_OUTLINE_BLEED,
                            bottom: 4.0,
                            left: FOCUS_OUTLINE_BLEED + 8.0,
                        },
                    ),
                );
            } else {
                col = col.push(vertical_space().height(12.0 - FOCUS_OUTLINE_BLEED));
            }

            col = col.push(
                container(
                    column![
                        text("忘记密码？")
                            .font(semibold_sans)
                            .size(FONT_XS)
                            .color(p.text_primary),
                        text("请在其他设备上前往 login.u.sdo.com 找回你的通行证。")
                            .size(FONT_XS)
                            .color(p.text_primary),
                    ]
                    .spacing(2.0)
                    .width(Length::Fixed(357.0)),
                )
                .padding(Padding::from([0.0, FOCUS_OUTLINE_BLEED])),
            );
            col = col.push(vertical_space().height(12.0 - FOCUS_OUTLINE_BLEED));
            col = col.push(outlined_btn);

            container(col)
                .padding(Padding {
                    top: 120.0 - FOCUS_OUTLINE_BLEED,
                    right: 0.0,
                    bottom: 0.0,
                    left: 0.0,
                })
                .into()
        }

        // Frame `30:2910`: `无法登录` (`top: 160, width: 357`, left-aligned)
        LocalWizardStep::BlockedRiskControl => {
            let content = column![
                text("无法登录")
                    .font(FONT_SERIF_BOLD)
                    .size(FONT_LG)
                    .color(p.text_primary),
                text("服务器要求你进行额外验证。这导致 Sharlayan 无法直接登录到你的通行证。")
                    .size(FONT_BODY)
                    .color(p.text_primary),
                text("这可能是因为你在异地登录、行为异常所导致的风控。在特殊时期，从海外登录的玩家可能也会受到影响。")
                    .size(FONT_BODY)
                    .color(p.text_primary),
                text("你可以尝试在手机上绑定「叨鱼」app，以便使用其他方式登录。")
                    .size(FONT_BODY)
                    .color(p.text_primary),
            ]
            .spacing(16.0)
            .width(Length::Fixed(357.0));

            container(content)
                .padding(Padding {
                    top: 160.0,
                    right: FOCUS_OUTLINE_BLEED,
                    bottom: 0.0,
                    left: FOCUS_OUTLINE_BLEED,
                })
                .into()
        }
    }
}

fn view_qr_card_256<'a>(
    p: PaletteTokens,
    qr_handle: Option<&'a image::Handle>,
    expired_or_error: bool,
    fallback_status: &'a str,
    refresh_msg: UiMessage,
) -> Element<'a, UiMessage> {
    let white_card_style = |_theme: &iced::Theme| container::Style {
        background: Some(Background::Color(Color::WHITE)),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: RADIUS_MD.into(),
        },
        shadow: Shadow::default(),
        ..Default::default()
    };

    if let Some(handle) = qr_handle {
        if !expired_or_error {
            return container(
                image(handle.clone())
                    .width(Length::Fixed(212.0))
                    .height(Length::Fixed(212.0))
                    .filter_method(image::FilterMethod::Nearest),
            )
            .width(Length::Fixed(256.0))
            .height(Length::Fixed(256.0))
            .padding(22.0)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(white_card_style)
            .into();
        }
    }

    let inner: Element<'a, UiMessage> = if expired_or_error {
        button(
            column![
                text(fallback_status)
                    .size(FONT_XS)
                    .color(Color::from_rgb8(71, 85, 105))
                    .align_x(Alignment::Center),
                text("点击或按 A 重新获取")
                    .size(FONT_XS)
                    .color(p.accent_active)
                    .align_x(Alignment::Center),
            ]
            .spacing(8.0)
            .align_x(Alignment::Center),
        )
        .padding(16.0)
        .style(|_theme, _status| button::Style {
            background: None,
            text_color: Color::from_rgb8(17, 24, 39),
            border: Border::default(),
            shadow: Shadow::default(),
        })
        .on_press(refresh_msg)
        .into()
    } else {
        text(if fallback_status.is_empty() {
            "正在获取二维码..."
        } else {
            fallback_status
        })
        .size(FONT_XS)
        .color(Color::from_rgb8(100, 116, 139))
        .align_x(Alignment::Center)
        .into()
    };

    container(inner)
        .width(Length::Fixed(256.0))
        .height(Length::Fixed(256.0))
        .padding(20.0)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(white_card_style)
        .into()
}

fn view_controller_prompt_bar<'a>(props: &LoginViewProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;
    let mut items = row![horizontal_space()]
        .spacing(16.0)
        .align_y(Alignment::Center);

    match props.active_rail {
        LoginRailItem::DaoyuQr => {
            if props.daoyu_scanned_pending_confirm {
                items = items.push(prompt_item(
                    p,
                    SvgIcon::ControllerBOutline,
                    "重新扫码",
                    Some(UiMessage::RefreshDaoyuQr),
                ));
            } else if props.daoyu_expired {
                items = items.push(prompt_item(
                    p,
                    SvgIcon::ControllerAOutline,
                    "重新获取",
                    Some(UiMessage::RefreshDaoyuQr),
                ));
            }
            items = items.push(prompt_item(
                p,
                SvgIcon::ControllerOptionsOutline,
                "暂时跳过",
                Some(UiMessage::SkipLoginForNow),
            ));
            items = items.push(prompt_item(
                p,
                SvgIcon::ControllerDpadVerticalOutline,
                "切换登录方式",
                None,
            ));
        }
        LoginRailItem::MobileBrowser => {
            if props.lan_sas_code.is_some() || props.lan_sas_confirmed {
                items = items.push(prompt_item(
                    p,
                    SvgIcon::ControllerBOutline,
                    "重新开始",
                    Some(UiMessage::RefreshLanQr),
                ));
            } else if props.lan_error_or_expired {
                items = items.push(prompt_item(
                    p,
                    SvgIcon::ControllerAOutline,
                    "重新获取",
                    Some(UiMessage::RefreshLanQr),
                ));
            }
            items = items.push(prompt_item(
                p,
                SvgIcon::ControllerOptionsOutline,
                "暂时跳过",
                Some(UiMessage::SkipLoginForNow),
            ));
            items = items.push(prompt_item(
                p,
                SvgIcon::ControllerDpadVerticalOutline,
                "切换登录方式",
                None,
            ));
        }
        LoginRailItem::LocalHandheld => {
            let on_rail = matches!(props.focus, FocusId::LoginRail(_));
            if on_rail {
                if props.wizard_step != LocalWizardStep::BlockedRiskControl {
                    items = items.push(prompt_item(
                        p,
                        SvgIcon::ControllerAOutline,
                        "进入输入",
                        Some(UiMessage::Gamepad(GamepadAction::Confirm)),
                    ));
                }
                if props.wizard_step != LocalWizardStep::AccountInput {
                    let b_label = if props.wizard_step == LocalWizardStep::BlockedRiskControl {
                        "重试"
                    } else {
                        "返回"
                    };
                    items = items.push(prompt_item(
                        p,
                        SvgIcon::ControllerBOutline,
                        b_label,
                        Some(UiMessage::BackLoginStep),
                    ));
                }
                items = items.push(prompt_item(
                    p,
                    SvgIcon::ControllerOptionsOutline,
                    "暂时跳过",
                    Some(UiMessage::SkipLoginForNow),
                ));
                items = items.push(prompt_item(
                    p,
                    SvgIcon::ControllerDpadVerticalOutline,
                    "切换登录方式",
                    None,
                ));
            } else {
                match props.wizard_step {
                    LocalWizardStep::AccountInput => {
                        let (a_label, a_msg) = if props.focus == FocusId::LoginFormInput {
                            ("弹出键盘", UiMessage::FocusLocalInput)
                        } else {
                            ("下一步", UiMessage::SubmitLocalForm)
                        };
                        items = items.push(prompt_item(
                            p,
                            SvgIcon::ControllerAOutline,
                            a_label,
                            Some(a_msg),
                        ));
                    }
                    LocalWizardStep::DaoyuPushConfirm => {
                        items = items.push(prompt_item(
                            p,
                            SvgIcon::ControllerBOutline,
                            "返回",
                            Some(UiMessage::BackLoginStep),
                        ));
                    }
                    LocalWizardStep::PasswordInput => {
                        let (a_label, a_msg) = if props.focus == FocusId::LoginFormInput {
                            ("弹出键盘", UiMessage::FocusLocalInput)
                        } else {
                            ("登录", UiMessage::SubmitLocalForm)
                        };
                        items = items.push(prompt_item(
                            p,
                            SvgIcon::ControllerAOutline,
                            a_label,
                            Some(a_msg),
                        ));
                        items = items.push(prompt_item(
                            p,
                            SvgIcon::ControllerBOutline,
                            "返回",
                            Some(UiMessage::BackLoginStep),
                        ));
                    }
                    LocalWizardStep::BlockedRiskControl => {
                        items = items.push(prompt_item(
                            p,
                            SvgIcon::ControllerBOutline,
                            "重试",
                            Some(UiMessage::BackLoginStep),
                        ));
                    }
                }
                items = items.push(prompt_item(
                    p,
                    SvgIcon::ControllerOptionsOutline,
                    "暂时跳过",
                    Some(UiMessage::SkipLoginForNow),
                ));
                items = items.push(prompt_item(
                    p,
                    SvgIcon::ControllerDpadLeftOutline,
                    "选择登录方式",
                    Some(UiMessage::Gamepad(GamepadAction::Move(
                        crate::ui::focus::FocusDir::Left,
                    ))),
                ));
            }
        }
    }

    container(items)
        .padding(Padding::from([0.0, 12.0]))
        .width(Length::Fill)
        .height(Length::Fixed(48.0))
        .align_y(Alignment::Center)
        .into()
}

fn prompt_item<'a>(
    p: PaletteTokens,
    icon: SvgIcon,
    label: &'a str,
    on_click: Option<UiMessage>,
) -> Element<'a, UiMessage> {
    let row_el = row![
        svg_icon(icon, 24.0, 24.0, Some(p.text_secondary)),
        text(label).size(FONT_XS).color(p.text_secondary),
    ]
    .spacing(6.0)
    .align_y(Alignment::Center);

    if let Some(msg) = on_click {
        button(row_el)
            .padding(4.0)
            .style(figma_controller_prompt_button_style(p))
            .on_press(msg)
            .into()
    } else {
        container(row_el).padding(4.0).into()
    }
}
