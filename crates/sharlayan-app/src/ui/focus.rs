//! 2D directional focus navigation graph for Good-to-know, Login, and 3-Tab Main Dashboard.
//!
//! Hand-editing guide:
//! - Add or reorder focusable elements in [`FocusId`] and update [`next_login_focus`] or
//!   [`next_dashboard_focus`] to tweak D-Pad / Left-Stick cursor flow.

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

/// Sub-step of the right-hand panel when [`LoginRailItem::LocalHandheld`] (`虚拟键盘登录`) is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LocalWizardStep {
    /// Step 1 (`26:2164` / `26:2610`): Enter account + `下一步`.
    #[default]
    AccountInput,
    /// Step 2a (`30:2663`): Waiting for Daoyu 1-tap Push confirmation + `改为使用密码`.
    DaoyuPushConfirm,
    /// Step 2b (`30:2781`): Enter 6-char Daoyu dynamic code or static password + `登录`.
    PasswordInput,
    /// Step 3 (`30:2910`): `无法登录` risk-control / extra-verification fallback notice.
    BlockedRiskControl,
}

/// Center 3-Tab page switcher on the Figma Main Dashboard Bottom Bar (`L1` / `R1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DashboardTab {
    #[default]
    News = 0,
    SystemStat = 1,
    Pref = 2,
}

impl DashboardTab {
    pub const ALL: [Self; 3] = [Self::News, Self::SystemStat, Self::Pref];

    pub fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::News,
            1 => Self::SystemStat,
            _ => Self::Pref,
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn prev(self) -> Self {
        Self::from_index(self.index().saturating_sub(1))
    }

    pub fn next(self) -> Self {
        Self::from_index((self.index() + 1).min(2))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusId {
    // --- First-Run Disclaimer (`Good-to-know`) ---
    DisclaimerAccept,

    // --- Login Screen ---
    LoginRail(LoginRailItem),
    LoginFormInput,
    LoginFormSubmit,

    // --- Main Dashboard Tab 0 (`news`) ---
    NewsPortal(usize),
    BannerCard,
    NewsTab(usize), // 0 = 新闻公告, 1 = 活动话题
    NewsItem(usize),

    // --- Main Dashboard Tab 1 (`systemstat`) ---
    WorldAreaTab(usize),

    // --- Main Dashboard Tab 2 (`pref`) ---
    SettingsFastVerify,
    SettingsDeepRepair,
    SettingsToggleTheme,
    SettingsSecondaryLink(usize),

    // --- Main Dashboard Floating Bottom Bar (`58:3045`) ---
    BottomAccount,
    BottomTab(DashboardTab),
    BottomStartGame,
}

impl FocusId {
    pub fn is_bottom_bar(self) -> bool {
        matches!(
            self,
            Self::BottomAccount | Self::BottomTab(_) | Self::BottomStartGame
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DashboardFocusCtx {
    pub active_tab: DashboardTab,
    pub is_logged_in: bool,
    pub can_launch_action: bool,
    pub portal_count: usize,
    pub news_count: usize,
    pub area_tab_count: usize,
    pub active_area_idx: usize,
    pub secondary_link_count: usize,
}

pub fn bottom_bar_focus_order(is_logged_in: bool, can_launch_action: bool) -> Vec<FocusId> {
    let mut items = Vec::with_capacity(5);
    if is_logged_in {
        items.push(FocusId::BottomAccount);
    }
    for tab in DashboardTab::ALL {
        items.push(FocusId::BottomTab(tab));
    }
    if can_launch_action {
        items.push(FocusId::BottomStartGame);
    }
    items
}

/// Hidden convenience shortcut (`LT` / `RT`) when focus is already inside the Bottom Bar:
/// - `LT` (`left_trigger = true`) jumps directly to Account Logout (`BottomAccount`) if logged in.
/// - `RT` (`left_trigger = false`) jumps directly to Launch / Go-to-Login (`BottomStartGame`) if clickable.
pub fn bottom_bar_trigger_jump(
    current: FocusId,
    left_trigger: bool,
    is_logged_in: bool,
    can_launch_action: bool,
) -> FocusId {
    if !current.is_bottom_bar() {
        return current;
    }
    if left_trigger {
        if is_logged_in {
            FocusId::BottomAccount
        } else {
            current
        }
    } else if can_launch_action {
        FocusId::BottomStartGame
    } else {
        current
    }
}

pub fn next_login_focus(
    current: FocusId,
    dir: FocusDir,
    rail_selected: LoginRailItem,
    wizard_step: LocalWizardStep,
) -> FocusId {
    match current {
        FocusId::LoginRail(item) => match dir {
            FocusDir::Up => {
                FocusId::LoginRail(LoginRailItem::from_index(item.index().saturating_sub(1)))
            }
            FocusDir::Down => {
                FocusId::LoginRail(LoginRailItem::from_index((item.index() + 1).min(2)))
            }
            FocusDir::Right if item == LoginRailItem::LocalHandheld => match wizard_step {
                LocalWizardStep::AccountInput | LocalWizardStep::PasswordInput => {
                    FocusId::LoginFormInput
                }
                LocalWizardStep::DaoyuPushConfirm => FocusId::LoginFormSubmit,
                LocalWizardStep::BlockedRiskControl => current,
            },
            _ => current,
        },
        FocusId::LoginFormInput => match dir {
            FocusDir::Left => FocusId::LoginRail(rail_selected),
            FocusDir::Down => FocusId::LoginFormSubmit,
            FocusDir::Up | FocusDir::Right => current,
        },
        FocusId::LoginFormSubmit => match dir {
            FocusDir::Left => FocusId::LoginRail(rail_selected),
            FocusDir::Up => match wizard_step {
                LocalWizardStep::AccountInput | LocalWizardStep::PasswordInput => {
                    FocusId::LoginFormInput
                }
                LocalWizardStep::DaoyuPushConfirm | LocalWizardStep::BlockedRiskControl => current,
            },
            FocusDir::Down | FocusDir::Right => current,
        },
        _ => FocusId::LoginRail(rail_selected),
    }
}

pub fn entry_focus_for_upper_tab(ctx: DashboardFocusCtx) -> FocusId {
    match ctx.active_tab {
        DashboardTab::News => {
            if ctx.news_count > 0 {
                FocusId::NewsItem(ctx.news_count - 1)
            } else {
                FocusId::BannerCard
            }
        }
        DashboardTab::SystemStat => {
            if ctx.area_tab_count > 0 {
                FocusId::WorldAreaTab(ctx.active_area_idx.min(ctx.area_tab_count - 1))
            } else {
                FocusId::BottomTab(DashboardTab::SystemStat)
            }
        }
        DashboardTab::Pref => {
            if ctx.secondary_link_count > 0 {
                FocusId::SettingsSecondaryLink(0)
            } else {
                FocusId::SettingsToggleTheme
            }
        }
    }
}

pub fn next_dashboard_focus(current: FocusId, dir: FocusDir, ctx: DashboardFocusCtx) -> FocusId {
    if current.is_bottom_bar() {
        let order = bottom_bar_focus_order(ctx.is_logged_in, ctx.can_launch_action);
        let cur_pos = order
            .iter()
            .position(|&f| f == current)
            .or_else(|| {
                order
                    .iter()
                    .position(|&f| f == FocusId::BottomTab(ctx.active_tab))
            })
            .unwrap_or(0);
        return match dir {
            FocusDir::Left => order[cur_pos.saturating_sub(1)],
            FocusDir::Right => order[(cur_pos + 1).min(order.len().saturating_sub(1))],
            FocusDir::Up => entry_focus_for_upper_tab(ctx),
            FocusDir::Down => order[cur_pos],
        };
    }

    let max_portal = ctx.portal_count.saturating_sub(1);
    let max_news = ctx.news_count.saturating_sub(1);
    let max_area = ctx.area_tab_count.saturating_sub(1);
    let max_sec_link = ctx.secondary_link_count.saturating_sub(1);
    let bottom_landing = FocusId::BottomTab(ctx.active_tab);

    match current {
        // --- Tab 0: News ---
        FocusId::NewsPortal(idx) => match dir {
            FocusDir::Left => FocusId::NewsPortal(idx.saturating_sub(1)),
            FocusDir::Right => FocusId::NewsPortal((idx + 1).min(max_portal)),
            FocusDir::Down => FocusId::BannerCard,
            FocusDir::Up => current,
        },
        FocusId::BannerCard => match dir {
            FocusDir::Up => {
                if ctx.portal_count > 0 {
                    FocusId::NewsPortal(0)
                } else {
                    current
                }
            }
            FocusDir::Down => FocusId::NewsTab(0),
            FocusDir::Left | FocusDir::Right => current,
        },
        FocusId::NewsTab(tab) => match dir {
            FocusDir::Up => FocusId::BannerCard,
            FocusDir::Left => FocusId::NewsTab(0),
            FocusDir::Right => FocusId::NewsTab((tab + 1).min(1)),
            FocusDir::Down => {
                if ctx.news_count > 0 {
                    FocusId::NewsItem(0)
                } else {
                    bottom_landing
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
                    bottom_landing
                }
            }
            FocusDir::Left | FocusDir::Right => current,
        },

        // --- Tab 1: SystemStat ---
        FocusId::WorldAreaTab(idx) => match dir {
            FocusDir::Left => FocusId::WorldAreaTab(idx.saturating_sub(1)),
            FocusDir::Right => FocusId::WorldAreaTab((idx + 1).min(max_area)),
            FocusDir::Down => bottom_landing,
            FocusDir::Up => current,
        },

        // --- Tab 2: Pref ---
        FocusId::SettingsFastVerify => match dir {
            FocusDir::Right => FocusId::SettingsDeepRepair,
            FocusDir::Down => FocusId::SettingsToggleTheme,
            FocusDir::Up | FocusDir::Left => current,
        },
        FocusId::SettingsDeepRepair => match dir {
            FocusDir::Left => FocusId::SettingsFastVerify,
            FocusDir::Down => FocusId::SettingsToggleTheme,
            FocusDir::Up | FocusDir::Right => current,
        },
        FocusId::SettingsToggleTheme => match dir {
            FocusDir::Up => FocusId::SettingsFastVerify,
            FocusDir::Down => {
                if ctx.secondary_link_count > 0 {
                    FocusId::SettingsSecondaryLink(0)
                } else {
                    bottom_landing
                }
            }
            FocusDir::Left | FocusDir::Right => current,
        },
        FocusId::SettingsSecondaryLink(idx) => match dir {
            FocusDir::Left => FocusId::SettingsSecondaryLink(idx.saturating_sub(1)),
            FocusDir::Right => FocusId::SettingsSecondaryLink((idx + 1).min(max_sec_link)),
            FocusDir::Up => FocusId::SettingsToggleTheme,
            FocusDir::Down => bottom_landing,
        },

        _ => {
            if ctx.can_launch_action {
                FocusId::BottomStartGame
            } else {
                bottom_landing
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_rail_and_wizard_navigation() {
        let f0 = FocusId::LoginRail(LoginRailItem::DaoyuQr);
        let f1 = next_login_focus(
            f0,
            FocusDir::Down,
            LoginRailItem::DaoyuQr,
            LocalWizardStep::AccountInput,
        );
        assert_eq!(f1, FocusId::LoginRail(LoginRailItem::MobileBrowser));

        assert_eq!(
            next_login_focus(
                f1,
                FocusDir::Right,
                LoginRailItem::MobileBrowser,
                LocalWizardStep::AccountInput
            ),
            f1
        );

        let f2 = next_login_focus(
            f1,
            FocusDir::Down,
            LoginRailItem::MobileBrowser,
            LocalWizardStep::AccountInput,
        );
        assert_eq!(f2, FocusId::LoginRail(LoginRailItem::LocalHandheld));
        let inp = next_login_focus(
            f2,
            FocusDir::Right,
            LoginRailItem::LocalHandheld,
            LocalWizardStep::AccountInput,
        );
        assert_eq!(inp, FocusId::LoginFormInput);
        let sub = next_login_focus(
            inp,
            FocusDir::Down,
            LoginRailItem::LocalHandheld,
            LocalWizardStep::AccountInput,
        );
        assert_eq!(sub, FocusId::LoginFormSubmit);
        assert_eq!(
            next_login_focus(
                sub,
                FocusDir::Left,
                LoginRailItem::LocalHandheld,
                LocalWizardStep::AccountInput
            ),
            f2
        );
    }

    #[test]
    fn bottom_bar_roams_all_clickable_items_and_supports_trigger_shortcuts() {
        let ctx_ready = DashboardFocusCtx {
            active_tab: DashboardTab::News,
            is_logged_in: true,
            can_launch_action: true,
            portal_count: 4,
            news_count: 6,
            area_tab_count: 4,
            active_area_idx: 0,
            secondary_link_count: 3,
        };

        // Roam right-to-left across Start -> Pref -> SystemStat -> News -> Account
        let s = FocusId::BottomStartGame;
        let t2 = next_dashboard_focus(s, FocusDir::Left, ctx_ready);
        assert_eq!(t2, FocusId::BottomTab(DashboardTab::Pref));
        let t1 = next_dashboard_focus(t2, FocusDir::Left, ctx_ready);
        assert_eq!(t1, FocusId::BottomTab(DashboardTab::SystemStat));
        let t0 = next_dashboard_focus(t1, FocusDir::Left, ctx_ready);
        assert_eq!(t0, FocusId::BottomTab(DashboardTab::News));
        let acc = next_dashboard_focus(t0, FocusDir::Left, ctx_ready);
        assert_eq!(acc, FocusId::BottomAccount);
        assert_eq!(next_dashboard_focus(acc, FocusDir::Left, ctx_ready), acc);

        // Hidden LT / RT jumps while focused on bottom bar
        assert_eq!(
            bottom_bar_trigger_jump(t1, true, true, true),
            FocusId::BottomAccount
        );
        assert_eq!(
            bottom_bar_trigger_jump(t1, false, true, true),
            FocusId::BottomStartGame
        );
        // LT / RT is ignored when focus is in the upper page
        assert_eq!(
            bottom_bar_trigger_jump(FocusId::BannerCard, true, true, true),
            FocusId::BannerCard
        );

        // Unauthenticated + Maintenance/Loading: skips non-clickable Account & Start
        let ctx_unauth_loading = DashboardFocusCtx {
            is_logged_in: false,
            can_launch_action: false,
            ..ctx_ready
        };
        assert_eq!(
            next_dashboard_focus(t0, FocusDir::Left, ctx_unauth_loading),
            t0
        );
        assert_eq!(
            next_dashboard_focus(t2, FocusDir::Right, ctx_unauth_loading),
            t2
        );
        assert_eq!(bottom_bar_trigger_jump(t1, true, false, false), t1);
        assert_eq!(bottom_bar_trigger_jump(t1, false, false, false), t1);
    }
}
