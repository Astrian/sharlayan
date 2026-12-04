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

    // --- Main Dashboard Tab 0 (`news` Bento layout `61:3386`) ---
    /// Top-left `Carousel` Bento (`64:3446`); Right Stick Left/Right switches slides.
    NewsCarousel,
    /// Bottom-left `Quick link` Bento (`78:3608`) `3×2` grid (`0..6`), focused with outline.
    NewsQuickLink(usize),
    /// Right `News list` Bento (`78:3639`); Right Stick Up/Down moves selected item.
    NewsList,

    // --- Main Dashboard Tab 1 (`systemstat`) ---
    WorldAreaTab(usize),

    // --- Main Dashboard Tab 2 (`pref`) ---
    SettingsFastVerify,
    SettingsDeepRepair,
    SettingsToggleTheme,
    SettingsSecondaryLink(usize),
    SettingsLogout,

    // --- Main Dashboard Floating Bottom Bar (`72:419`) ---
    BottomQuit,
    BottomTab(DashboardTab),
    BottomStartGame,
}

impl FocusId {
    pub fn is_bottom_bar(self) -> bool {
        matches!(
            self,
            Self::BottomQuit | Self::BottomTab(_) | Self::BottomStartGame
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DashboardFocusCtx {
    pub active_tab: DashboardTab,
    pub is_logged_in: bool,
    pub can_launch_action: bool,
    pub quick_link_count: usize,
    pub news_selected_in_lower_half: bool,
    pub area_tab_count: usize,
    pub active_area_idx: usize,
    pub secondary_link_count: usize,
}

pub fn bottom_bar_focus_order(can_launch_action: bool) -> Vec<FocusId> {
    let mut items = Vec::with_capacity(5);
    items.push(FocusId::BottomQuit);
    for tab in DashboardTab::ALL {
        items.push(FocusId::BottomTab(tab));
    }
    if can_launch_action {
        items.push(FocusId::BottomStartGame);
    }
    items
}

/// Convenience shortcut (`LT` / `RT`) when focus is already inside the Bottom Bar:
/// - `LT` (`left_trigger = true`) jumps directly to Quit Launcher (`BottomQuit`).
/// - `RT` (`left_trigger = false`) jumps directly to Launch / Go-to-Login (`BottomStartGame`) if clickable.
pub fn bottom_bar_trigger_jump(
    current: FocusId,
    left_trigger: bool,
    can_launch_action: bool,
) -> FocusId {
    if !current.is_bottom_bar() {
        return current;
    }
    if left_trigger {
        FocusId::BottomQuit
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
        DashboardTab::News => FocusId::NewsList,
        DashboardTab::SystemStat => {
            if ctx.area_tab_count > 0 {
                FocusId::WorldAreaTab(ctx.active_area_idx.min(ctx.area_tab_count - 1))
            } else {
                FocusId::BottomTab(DashboardTab::SystemStat)
            }
        }
        DashboardTab::Pref => {
            if ctx.is_logged_in {
                FocusId::SettingsLogout
            } else if ctx.secondary_link_count > 0 {
                FocusId::SettingsSecondaryLink(0)
            } else {
                FocusId::SettingsToggleTheme
            }
        }
    }
}

pub fn next_dashboard_focus(current: FocusId, dir: FocusDir, ctx: DashboardFocusCtx) -> FocusId {
    if current.is_bottom_bar() {
        let order = bottom_bar_focus_order(ctx.can_launch_action);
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
            FocusDir::Up => {
                if ctx.active_tab == DashboardTab::News && current == FocusId::BottomQuit {
                    if ctx.quick_link_count >= 4 {
                        FocusId::NewsQuickLink(3)
                    } else if ctx.quick_link_count > 0 {
                        FocusId::NewsQuickLink(0)
                    } else {
                        FocusId::NewsCarousel
                    }
                } else {
                    entry_focus_for_upper_tab(ctx)
                }
            }
            FocusDir::Down => order[cur_pos],
        };
    }

    let max_qlink = ctx.quick_link_count.saturating_sub(1);
    let max_area = ctx.area_tab_count.saturating_sub(1);
    let max_sec_link = ctx.secondary_link_count.saturating_sub(1);
    let bottom_landing = FocusId::BottomTab(ctx.active_tab);

    match current {
        // --- Tab 0: Bento News (`Carousel`, `3x2 Quick link`, `News list`) ---
        FocusId::NewsCarousel => match dir {
            FocusDir::Down => {
                if ctx.quick_link_count > 0 {
                    FocusId::NewsQuickLink(0)
                } else {
                    bottom_landing
                }
            }
            FocusDir::Right => FocusId::NewsList,
            FocusDir::Up | FocusDir::Left => current,
        },
        FocusId::NewsQuickLink(idx) => {
            let clamped = idx.min(max_qlink);
            let row = clamped / 3;
            let col = clamped % 3;
            match dir {
                FocusDir::Up => {
                    if row == 0 {
                        FocusId::NewsCarousel
                    } else {
                        FocusId::NewsQuickLink(clamped.saturating_sub(3))
                    }
                }
                FocusDir::Down => {
                    if row == 0 && clamped + 3 <= max_qlink {
                        FocusId::NewsQuickLink(clamped + 3)
                    } else if col == 0 {
                        FocusId::BottomQuit
                    } else {
                        bottom_landing
                    }
                }
                FocusDir::Left => {
                    if col > 0 {
                        FocusId::NewsQuickLink(clamped - 1)
                    } else {
                        current
                    }
                }
                FocusDir::Right => {
                    if col < 2 && clamped < max_qlink {
                        FocusId::NewsQuickLink(clamped + 1)
                    } else {
                        FocusId::NewsList
                    }
                }
            }
        }
        FocusId::NewsList => match dir {
            FocusDir::Left => {
                if ctx.news_selected_in_lower_half && ctx.quick_link_count > 0 {
                    FocusId::NewsQuickLink(2.min(max_qlink))
                } else {
                    FocusId::NewsCarousel
                }
            }
            FocusDir::Down => bottom_landing,
            FocusDir::Up | FocusDir::Right => current,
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
                } else if ctx.is_logged_in {
                    FocusId::SettingsLogout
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
            FocusDir::Down => {
                if ctx.is_logged_in {
                    FocusId::SettingsLogout
                } else {
                    bottom_landing
                }
            }
        },
        FocusId::SettingsLogout => match dir {
            FocusDir::Up => {
                if ctx.secondary_link_count > 0 {
                    FocusId::SettingsSecondaryLink(0)
                } else {
                    FocusId::SettingsToggleTheme
                }
            }
            FocusDir::Down => bottom_landing,
            FocusDir::Left | FocusDir::Right => current,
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
    fn bento_news_and_bottom_bar_roam_cleanly_with_3x2_quick_link_exception() {
        let ctx_ready = DashboardFocusCtx {
            active_tab: DashboardTab::News,
            is_logged_in: true,
            can_launch_action: true,
            quick_link_count: 6,
            news_selected_in_lower_half: false,
            area_tab_count: 4,
            active_area_idx: 0,
            secondary_link_count: 4,
        };

        // 1. Roam Bottom Bar right-to-left: Start -> Pref -> SystemStat -> News -> Quit
        let s = FocusId::BottomStartGame;
        let t2 = next_dashboard_focus(s, FocusDir::Left, ctx_ready);
        assert_eq!(t2, FocusId::BottomTab(DashboardTab::Pref));
        let t1 = next_dashboard_focus(t2, FocusDir::Left, ctx_ready);
        assert_eq!(t1, FocusId::BottomTab(DashboardTab::SystemStat));
        let t0 = next_dashboard_focus(t1, FocusDir::Left, ctx_ready);
        assert_eq!(t0, FocusId::BottomTab(DashboardTab::News));
        let quit = next_dashboard_focus(t0, FocusDir::Left, ctx_ready);
        assert_eq!(quit, FocusId::BottomQuit);
        assert_eq!(next_dashboard_focus(quit, FocusDir::Left, ctx_ready), quit);

        // 2. Up from Quit enters Quick Link row 1 col 0 (`3`); 3x2 grid navigates internally
        let q3 = next_dashboard_focus(quit, FocusDir::Up, ctx_ready);
        assert_eq!(q3, FocusId::NewsQuickLink(3));
        let q0 = next_dashboard_focus(q3, FocusDir::Up, ctx_ready);
        assert_eq!(q0, FocusId::NewsQuickLink(0));
        let car = next_dashboard_focus(q0, FocusDir::Up, ctx_ready);
        assert_eq!(car, FocusId::NewsCarousel);

        // 3. D-Pad switches Bento between Carousel <-> NewsList without getting trapped in rows
        let nl = next_dashboard_focus(car, FocusDir::Right, ctx_ready);
        assert_eq!(nl, FocusId::NewsList);
        assert_eq!(next_dashboard_focus(nl, FocusDir::Up, ctx_ready), nl);
        assert_eq!(next_dashboard_focus(nl, FocusDir::Down, ctx_ready), t0);
        assert_eq!(next_dashboard_focus(nl, FocusDir::Left, ctx_ready), car);

        // 4. Right edge of Quick Link (`col == 2`) transitions to NewsList
        let q2 = FocusId::NewsQuickLink(2);
        assert_eq!(next_dashboard_focus(q2, FocusDir::Right, ctx_ready), nl);

        // 5. LT / RT shortcuts on bottom bar
        assert_eq!(bottom_bar_trigger_jump(t1, true, true), FocusId::BottomQuit);
        assert_eq!(
            bottom_bar_trigger_jump(t1, false, true),
            FocusId::BottomStartGame
        );
        assert_eq!(
            bottom_bar_trigger_jump(FocusId::NewsCarousel, true, true),
            FocusId::NewsCarousel
        );
    }
}
