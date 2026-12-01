//! 2D directional focus navigation graph for Login, Main Dashboard, and Modal Popovers.
//!
//! Hand-editing guide:
//! - Add or reorder focusable elements in [`FocusId`] and update [`next_login_focus`] /
//!   [`next_dashboard_focus`] / [`next_modal_focus`] to tweak D-Pad / Left-Stick cursor flow.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusDir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginRailItem {
    DaoyuQr = 0,
    MobileBrowser = 1,
    LocalHandheld = 2,
}

impl LoginRailItem {
    pub fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::DaoyuQr,
            1 => Self::MobileBrowser,
            _ => Self::LocalHandheld,
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusId {
    // --- Login Screen ---
    LoginRail(LoginRailItem),
    LoginFormAccount,
    LoginFormSecret,
    LoginFormSubmit,

    // --- Main Dashboard: Top Bar ---
    TopPortal(usize),
    TopSettings,

    // --- Main Dashboard: Left News Column ---
    BannerCard,
    NewsTab(usize), // 0 = 新闻公告, 1 = 活动话题
    NewsItem(usize),

    // --- Main Dashboard: Right Server Status Column ---
    WorldAreaTab(usize),

    // --- Main Dashboard: Full-Width Bottom Bar ---
    BottomAccount,
    BottomAreaSelector,
    BottomStartGame,

    // --- Account Popover ---
    AccountLogoutConfirm,
    AccountPopoverClose,

    // --- Data Center Selector Popover ---
    AreaOption(usize),

    // --- Settings Drawer ---
    SettingsFastVerify,
    SettingsDeepRepair,
    SettingsToggleTheme,
    SettingsSecondaryLink(usize),
    SettingsClose,
}

pub fn next_login_focus(current: FocusId, dir: FocusDir, rail_selected: LoginRailItem) -> FocusId {
    match current {
        FocusId::LoginRail(item) => match dir {
            FocusDir::Up => FocusId::LoginRail(LoginRailItem::from_index(item.index().saturating_sub(1))),
            FocusDir::Down => FocusId::LoginRail(LoginRailItem::from_index((item.index() + 1).min(2))),
            FocusDir::Right if item == LoginRailItem::LocalHandheld => FocusId::LoginFormAccount,
            _ => current,
        },
        FocusId::LoginFormAccount => match dir {
            FocusDir::Left => FocusId::LoginRail(rail_selected),
            FocusDir::Down => FocusId::LoginFormSecret,
            _ => current,
        },
        FocusId::LoginFormSecret => match dir {
            FocusDir::Left => FocusId::LoginRail(rail_selected),
            FocusDir::Up => FocusId::LoginFormAccount,
            FocusDir::Down => FocusId::LoginFormSubmit,
            FocusDir::Right => current,
        },
        FocusId::LoginFormSubmit => match dir {
            FocusDir::Left => FocusId::LoginRail(rail_selected),
            FocusDir::Up => FocusId::LoginFormSecret,
            _ => current,
        },
        _ => FocusId::LoginRail(rail_selected),
    }
}

pub fn next_dashboard_focus(
    current: FocusId,
    dir: FocusDir,
    portal_count: usize,
    news_count: usize,
    area_tab_count: usize,
) -> FocusId {
    let max_portal = portal_count.saturating_sub(1);
    let max_news = news_count.saturating_sub(1);
    let max_area = area_tab_count.saturating_sub(1);

    match current {
        FocusId::TopPortal(idx) => match dir {
            FocusDir::Left => FocusId::TopPortal(idx.saturating_sub(1)),
            FocusDir::Right => {
                if idx < max_portal {
                    FocusId::TopPortal(idx + 1)
                } else {
                    FocusId::TopSettings
                }
            }
            FocusDir::Down => FocusId::BannerCard,
            FocusDir::Up => current,
        },
        FocusId::TopSettings => match dir {
            FocusDir::Left => FocusId::TopPortal(max_portal),
            FocusDir::Down => {
                if area_tab_count > 0 {
                    FocusId::WorldAreaTab(0)
                } else {
                    FocusId::BottomStartGame
                }
            }
            _ => current,
        },
        FocusId::BannerCard => match dir {
            FocusDir::Up => FocusId::TopPortal(0),
            FocusDir::Down => FocusId::NewsTab(0),
            FocusDir::Right if area_tab_count > 0 => FocusId::WorldAreaTab(0),
            _ => current,
        },
        FocusId::NewsTab(tab) => match dir {
            FocusDir::Up => FocusId::BannerCard,
            FocusDir::Left => FocusId::NewsTab(0),
            FocusDir::Right => {
                if tab == 0 {
                    FocusId::NewsTab(1)
                } else if area_tab_count > 0 {
                    FocusId::WorldAreaTab(0)
                } else {
                    current
                }
            }
            FocusDir::Down => {
                if news_count > 0 {
                    FocusId::NewsItem(0)
                } else {
                    FocusId::BottomAccount
                }
            }
        },
        FocusId::NewsItem(idx) => match dir {
            FocusDir::Up => {
                if idx == 0 {
                    FocusId::NewsTab(0)
                } else {
                    FocusId::NewsItem(idx - 1)
                }
            }
            FocusDir::Down => {
                if idx < max_news {
                    FocusId::NewsItem(idx + 1)
                } else {
                    FocusId::BottomAccount
                }
            }
            FocusDir::Right => {
                if area_tab_count > 0 {
                    FocusId::WorldAreaTab(0)
                } else {
                    FocusId::BottomStartGame
                }
            }
            FocusDir::Left => current,
        },
        FocusId::WorldAreaTab(idx) => match dir {
            FocusDir::Up => FocusId::TopSettings,
            FocusDir::Left => {
                if idx > 0 {
                    FocusId::WorldAreaTab(idx - 1)
                } else {
                    FocusId::BannerCard
                }
            }
            FocusDir::Right => FocusId::WorldAreaTab((idx + 1).min(max_area)),
            FocusDir::Down => FocusId::BottomAreaSelector,
        },
        FocusId::BottomAccount => match dir {
            FocusDir::Up => {
                if news_count > 0 {
                    FocusId::NewsItem(max_news)
                } else {
                    FocusId::BannerCard
                }
            }
            FocusDir::Right => FocusId::BottomAreaSelector,
            _ => current,
        },
        FocusId::BottomAreaSelector => match dir {
            FocusDir::Left => FocusId::BottomAccount,
            FocusDir::Right => FocusId::BottomStartGame,
            FocusDir::Up => {
                if area_tab_count > 0 {
                    FocusId::WorldAreaTab(0)
                } else {
                    FocusId::BannerCard
                }
            }
            FocusDir::Down => current,
        },
        FocusId::BottomStartGame => match dir {
            FocusDir::Left => FocusId::BottomAreaSelector,
            FocusDir::Up => {
                if area_tab_count > 0 {
                    FocusId::WorldAreaTab(max_area)
                } else {
                    FocusId::TopSettings
                }
            }
            _ => current,
        },
        _ => FocusId::BottomStartGame,
    }
}

pub fn next_account_popover_focus(current: FocusId, dir: FocusDir) -> FocusId {
    match (current, dir) {
        (FocusId::AccountLogoutConfirm, FocusDir::Down | FocusDir::Right) => {
            FocusId::AccountPopoverClose
        }
        (FocusId::AccountPopoverClose, FocusDir::Up | FocusDir::Left) => {
            FocusId::AccountLogoutConfirm
        }
        (FocusId::AccountLogoutConfirm | FocusId::AccountPopoverClose, _) => current,
        _ => FocusId::AccountLogoutConfirm,
    }
}

pub fn next_area_popover_focus(current: FocusId, dir: FocusDir, count: usize) -> FocusId {
    if count == 0 {
        return FocusId::BottomAreaSelector;
    }
    let max_idx = count - 1;
    match current {
        FocusId::AreaOption(idx) => match dir {
            FocusDir::Up | FocusDir::Left => FocusId::AreaOption(idx.saturating_sub(1)),
            FocusDir::Down | FocusDir::Right => FocusId::AreaOption((idx + 1).min(max_idx)),
        },
        _ => FocusId::AreaOption(0),
    }
}

pub fn next_settings_focus(current: FocusId, dir: FocusDir, link_count: usize) -> FocusId {
    let max_link = link_count.saturating_sub(1);
    match current {
        FocusId::SettingsFastVerify => match dir {
            FocusDir::Right => FocusId::SettingsDeepRepair,
            FocusDir::Down => FocusId::SettingsToggleTheme,
            FocusDir::Up => FocusId::SettingsClose,
            FocusDir::Left => current,
        },
        FocusId::SettingsDeepRepair => match dir {
            FocusDir::Left => FocusId::SettingsFastVerify,
            FocusDir::Down => FocusId::SettingsToggleTheme,
            FocusDir::Up => FocusId::SettingsClose,
            FocusDir::Right => current,
        },
        FocusId::SettingsToggleTheme => match dir {
            FocusDir::Up => FocusId::SettingsFastVerify,
            FocusDir::Down => {
                if link_count > 0 {
                    FocusId::SettingsSecondaryLink(0)
                } else {
                    FocusId::SettingsClose
                }
            }
            _ => current,
        },
        FocusId::SettingsSecondaryLink(idx) => match dir {
            FocusDir::Left => FocusId::SettingsSecondaryLink(idx.saturating_sub(1)),
            FocusDir::Right => FocusId::SettingsSecondaryLink((idx + 1).min(max_link)),
            FocusDir::Up => FocusId::SettingsToggleTheme,
            FocusDir::Down => FocusId::SettingsClose,
        },
        FocusId::SettingsClose => match dir {
            FocusDir::Down => FocusId::SettingsFastVerify,
            FocusDir::Up => {
                if link_count > 0 {
                    FocusId::SettingsSecondaryLink(0)
                } else {
                    FocusId::SettingsToggleTheme
                }
            }
            _ => current,
        },
        _ => FocusId::SettingsFastVerify,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_rail_and_form_navigation() {
        let f0 = FocusId::LoginRail(LoginRailItem::DaoyuQr);
        let f1 = next_login_focus(f0, FocusDir::Down, LoginRailItem::DaoyuQr);
        assert_eq!(f1, FocusId::LoginRail(LoginRailItem::MobileBrowser));

        // Right from QR modes stays on rail
        assert_eq!(
            next_login_focus(f1, FocusDir::Right, LoginRailItem::MobileBrowser),
            f1
        );

        // Down to LocalHandheld, then Right enters account input
        let f2 = next_login_focus(f1, FocusDir::Down, LoginRailItem::MobileBrowser);
        assert_eq!(f2, FocusId::LoginRail(LoginRailItem::LocalHandheld));
        let acc = next_login_focus(f2, FocusDir::Right, LoginRailItem::LocalHandheld);
        assert_eq!(acc, FocusId::LoginFormAccount);
        let sec = next_login_focus(acc, FocusDir::Down, LoginRailItem::LocalHandheld);
        assert_eq!(sec, FocusId::LoginFormSecret);
        let sub = next_login_focus(sec, FocusDir::Down, LoginRailItem::LocalHandheld);
        assert_eq!(sub, FocusId::LoginFormSubmit);
        assert_eq!(
            next_login_focus(sub, FocusDir::Left, LoginRailItem::LocalHandheld),
            f2
        );
    }

    #[test]
    fn dashboard_bottom_bar_and_grid_navigation() {
        let start = FocusId::BottomStartGame;
        let area = next_dashboard_focus(start, FocusDir::Left, 4, 6, 4);
        assert_eq!(area, FocusId::BottomAreaSelector);
        let acc = next_dashboard_focus(area, FocusDir::Left, 4, 6, 4);
        assert_eq!(acc, FocusId::BottomAccount);
        let last_news = next_dashboard_focus(acc, FocusDir::Up, 4, 6, 4);
        assert_eq!(last_news, FocusId::NewsItem(5));
    }
}
