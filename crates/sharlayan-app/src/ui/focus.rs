//! 2D directional focus navigation graph for Good-to-know, Login, and 3-Tab Main Dashboard.
//!
//! Hand-editing guide:
//! - Add or reorder focusable elements in [`FocusId`] and update [`next_login_focus`] or
//!   [`next_dashboard_focus`] to tweak D-Pad / Left-Stick cursor flow.

use crate::ui::views::PrefCategory;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusDir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusId {
    // --- First-Run Disclaimer (`Good-to-know`) ---
    DisclaimerAccept,

    // --- Login Screen ---
    LoginRail(LoginRailItem),
    LoginFormInput,
    LoginFormSubmit,

    // --- Main Dashboard Tab 0 (`news` Bento layout `61:3386` / `145:1807`) ---
    /// Top-left `Carousel` Bento (`64:3446`); Right Stick Left/Right switches slides.
    NewsCarousel,
    /// Bottom-left `Quick link` Bento (`78:3608`) `3×2` grid (`0..6`), focused with outline.
    NewsQuickLink(usize),
    /// Right `News list` Bento (`400 × 456` normal or `400 × 328` scrollable); Right Stick Up/Down moves row.
    NewsList,
    /// Lower-right `Progress bento` (`143:1700`, `400 × 120`) shown during install/update/merge states.
    NewsProgressBento,

    // --- Main Dashboard Tab 2 (`pref` 2-column Preferences `165:5006`) ---
    /// Left `180 × 456` categories list (`游戏与环境` / `网络与更新` / `个性化` / `信息`).
    PrefSidebar(PrefCategory),
    /// `4 × 2` wallpaper grid (`0..8`) at the top of `Preference / Personalization` (`180:6471`).
    PrefWallpaper(usize),
    /// Interactive preference row (`0..N`) inside the active category's right-hand body.
    PrefItem(usize),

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
    pub can_launch_action: bool,
    pub quick_link_count: usize,
    pub news_selected_in_lower_half: bool,
    pub progress_bento_visible: bool,
    pub active_pref_cat: PrefCategory,
    pub pref_item_count: usize,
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
        DashboardTab::News => {
            if ctx.progress_bento_visible {
                FocusId::NewsProgressBento
            } else {
                FocusId::NewsList
            }
        }
        // Surge-style World Status matrix is pure glanceable telemetry; keep focus on Dock tab.
        DashboardTab::SystemStat => FocusId::BottomTab(DashboardTab::SystemStat),
        DashboardTab::Pref => FocusId::PrefSidebar(ctx.active_pref_cat),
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
            FocusDir::Up => match ctx.active_tab {
                DashboardTab::News if current == FocusId::BottomQuit => {
                    if ctx.quick_link_count >= 4 {
                        FocusId::NewsQuickLink(3)
                    } else if ctx.quick_link_count > 0 {
                        FocusId::NewsQuickLink(0)
                    } else {
                        FocusId::NewsCarousel
                    }
                }
                DashboardTab::Pref if current == FocusId::BottomQuit => {
                    FocusId::PrefSidebar(PrefCategory::Information)
                }
                DashboardTab::Pref => {
                    if ctx.active_pref_cat == PrefCategory::Personalization {
                        FocusId::PrefWallpaper(0)
                    } else if ctx.pref_item_count > 0 {
                        FocusId::PrefItem(0)
                    } else {
                        FocusId::PrefSidebar(ctx.active_pref_cat)
                    }
                }
                _ => entry_focus_for_upper_tab(ctx),
            },
            FocusDir::Down => order[cur_pos],
        };
    }

    let max_qlink = ctx.quick_link_count.saturating_sub(1);
    let bottom_landing = FocusId::BottomTab(ctx.active_tab);

    match current {
        // --- Tab 0: Bento News (`Carousel`, `3x2 Quick link`, `News list`, `Progress bento`) ---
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
                    } else if row > 0 && ctx.progress_bento_visible {
                        FocusId::NewsProgressBento
                    } else {
                        FocusId::NewsList
                    }
                }
            }
        }
        FocusId::NewsList => match dir {
            FocusDir::Left => {
                if !ctx.progress_bento_visible
                    && ctx.news_selected_in_lower_half
                    && ctx.quick_link_count > 0
                {
                    FocusId::NewsQuickLink(2.min(max_qlink))
                } else {
                    FocusId::NewsCarousel
                }
            }
            FocusDir::Down => {
                if ctx.progress_bento_visible {
                    FocusId::NewsProgressBento
                } else {
                    bottom_landing
                }
            }
            FocusDir::Up | FocusDir::Right => current,
        },
        FocusId::NewsProgressBento => match dir {
            FocusDir::Up => FocusId::NewsList,
            FocusDir::Down => bottom_landing,
            FocusDir::Left => {
                if ctx.quick_link_count >= 6 {
                    FocusId::NewsQuickLink(5)
                } else if ctx.quick_link_count > 0 {
                    FocusId::NewsQuickLink(max_qlink)
                } else {
                    FocusId::NewsCarousel
                }
            }
            FocusDir::Right => current,
        },

        // --- Tab 2: Preferences (`180` Left Sidebar + `756` Right Body) ---
        FocusId::PrefSidebar(cat) => match dir {
            FocusDir::Up => {
                let prev = cat.index().saturating_sub(1);
                FocusId::PrefSidebar(PrefCategory::from_index(prev))
            }
            FocusDir::Down => {
                if cat == PrefCategory::Information {
                    FocusId::BottomQuit
                } else {
                    FocusId::PrefSidebar(PrefCategory::from_index((cat.index() + 1).min(3)))
                }
            }
            FocusDir::Right => {
                if ctx.active_pref_cat == PrefCategory::Personalization {
                    FocusId::PrefWallpaper(0)
                } else if ctx.pref_item_count > 0 {
                    FocusId::PrefItem(0)
                } else {
                    current
                }
            }
            FocusDir::Left => current,
        },
        FocusId::PrefWallpaper(slot) => {
            let clamped = slot.min(7);
            let row = clamped / 4;
            let col = clamped % 4;
            match dir {
                FocusDir::Left => {
                    if col == 0 {
                        FocusId::PrefSidebar(PrefCategory::Personalization)
                    } else {
                        FocusId::PrefWallpaper(clamped - 1)
                    }
                }
                FocusDir::Right => {
                    if col < 3 {
                        FocusId::PrefWallpaper(clamped + 1)
                    } else {
                        current
                    }
                }
                FocusDir::Up => {
                    if row > 0 {
                        FocusId::PrefWallpaper(clamped - 4)
                    } else {
                        current
                    }
                }
                FocusDir::Down => {
                    if row == 0 {
                        FocusId::PrefWallpaper(clamped + 4)
                    } else if ctx.pref_item_count > 0 {
                        FocusId::PrefItem(0)
                    } else {
                        bottom_landing
                    }
                }
            }
        }
        FocusId::PrefItem(idx) => {
            let max_item = ctx.pref_item_count.saturating_sub(1);
            let clamped = idx.min(max_item);
            match dir {
                FocusDir::Left => FocusId::PrefSidebar(ctx.active_pref_cat),
                FocusDir::Up => {
                    if clamped > 0 {
                        FocusId::PrefItem(clamped - 1)
                    } else if ctx.active_pref_cat == PrefCategory::Personalization {
                        FocusId::PrefWallpaper(4)
                    } else {
                        current
                    }
                }
                FocusDir::Down => {
                    if clamped + 1 < ctx.pref_item_count {
                        FocusId::PrefItem(clamped + 1)
                    } else {
                        bottom_landing
                    }
                }
                FocusDir::Right => current,
            }
        }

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
    fn bento_news_progress_bento_and_preferences_roam_cleanly() {
        let mut ctx = DashboardFocusCtx {
            active_tab: DashboardTab::News,
            can_launch_action: true,
            quick_link_count: 6,
            news_selected_in_lower_half: false,
            progress_bento_visible: false,
            active_pref_cat: PrefCategory::GameAndEnv,
            pref_item_count: 7,
        };

        // 1. Roam Bottom Bar right-to-left: Start -> Pref -> SystemStat -> News -> Quit
        let s = FocusId::BottomStartGame;
        let t2 = next_dashboard_focus(s, FocusDir::Left, ctx);
        assert_eq!(t2, FocusId::BottomTab(DashboardTab::Pref));
        let t1 = next_dashboard_focus(t2, FocusDir::Left, ctx);
        assert_eq!(t1, FocusId::BottomTab(DashboardTab::SystemStat));
        let t0 = next_dashboard_focus(t1, FocusDir::Left, ctx);
        assert_eq!(t0, FocusId::BottomTab(DashboardTab::News));
        let quit = next_dashboard_focus(t0, FocusDir::Left, ctx);
        assert_eq!(quit, FocusId::BottomQuit);

        // 2. Up from Quit enters Quick Link row 1 col 0 (`3`)
        let q3 = next_dashboard_focus(quit, FocusDir::Up, ctx);
        assert_eq!(q3, FocusId::NewsQuickLink(3));
        let q0 = next_dashboard_focus(q3, FocusDir::Up, ctx);
        assert_eq!(q0, FocusId::NewsQuickLink(0));
        let car = next_dashboard_focus(q0, FocusDir::Up, ctx);
        assert_eq!(car, FocusId::NewsCarousel);

        // 3. When `progress_bento_visible` is true, Down from NewsList enters NewsProgressBento
        ctx.progress_bento_visible = true;
        let nl = next_dashboard_focus(car, FocusDir::Right, ctx);
        assert_eq!(nl, FocusId::NewsList);
        let pb = next_dashboard_focus(nl, FocusDir::Down, ctx);
        assert_eq!(pb, FocusId::NewsProgressBento);
        assert_eq!(
            next_dashboard_focus(pb, FocusDir::Left, ctx),
            FocusId::NewsQuickLink(5)
        );
        assert_eq!(next_dashboard_focus(pb, FocusDir::Down, ctx), t0);

        // 4. Preferences 2-column & Personalization 4x2 grid
        ctx.active_tab = DashboardTab::Pref;
        ctx.active_pref_cat = PrefCategory::Personalization;
        ctx.pref_item_count = 1;
        let side = FocusId::PrefSidebar(PrefCategory::Personalization);
        let wp0 = next_dashboard_focus(side, FocusDir::Right, ctx);
        assert_eq!(wp0, FocusId::PrefWallpaper(0));
        let wp4 = next_dashboard_focus(wp0, FocusDir::Down, ctx);
        assert_eq!(wp4, FocusId::PrefWallpaper(4));
        let p_row = next_dashboard_focus(wp4, FocusDir::Down, ctx);
        assert_eq!(p_row, FocusId::PrefItem(0));
        assert_eq!(next_dashboard_focus(p_row, FocusDir::Left, ctx), side);

        // 5. LT / RT shortcuts on bottom bar
        assert_eq!(bottom_bar_trigger_jump(t1, true, true), FocusId::BottomQuit);
        assert_eq!(
            bottom_bar_trigger_jump(t1, false, true),
            FocusId::BottomStartGame
        );
    }

    #[test]
    fn exhaustive_focus_graph_has_zero_deadlocks_or_invisible_targets() {
        use std::collections::{HashSet, VecDeque};

        let tabs = [
            DashboardTab::News,
            DashboardTab::SystemStat,
            DashboardTab::Pref,
        ];
        let pref_cats = [
            PrefCategory::GameAndEnv,
            PrefCategory::NetworkAndUpdate,
            PrefCategory::Personalization,
            PrefCategory::Information,
        ];
        let dirs = [
            FocusDir::Up,
            FocusDir::Down,
            FocusDir::Left,
            FocusDir::Right,
        ];

        for active_tab in tabs {
            for can_launch_action in [false, true] {
                for progress_bento_visible in [false, true] {
                    for active_pref_cat in pref_cats {
                        let pref_item_count = match active_pref_cat {
                            PrefCategory::GameAndEnv => 4,
                            PrefCategory::NetworkAndUpdate => 2,
                            PrefCategory::Personalization => 1,
                            PrefCategory::Information => 7,
                        };
                        let ctx = DashboardFocusCtx {
                            active_tab,
                            can_launch_action,
                            quick_link_count: 6,
                            news_selected_in_lower_half: false,
                            progress_bento_visible,
                            active_pref_cat,
                            pref_item_count,
                        };

                        // 1. Discover all reachable nodes from the active bottom tab via BFS
                        let root = FocusId::BottomTab(active_tab);
                        let mut reachable = HashSet::new();
                        let mut q = VecDeque::new();
                        reachable.insert(root);
                        q.push_back(root);

                        while let Some(cur) = q.pop_front() {
                            for d in dirs {
                                let nxt = next_dashboard_focus(cur, d, ctx);
                                if reachable.insert(nxt) {
                                    q.push_back(nxt);
                                }
                            }
                        }

                        // 2. Assert zero invisible/disabled focus targets are ever reachable
                        for &node in &reachable {
                            if !can_launch_action {
                                assert_ne!(
                                    node,
                                    FocusId::BottomStartGame,
                                    "disabled BottomStartGame must never be reachable ({ctx:?})"
                                );
                            }
                            if !progress_bento_visible || active_tab != DashboardTab::News {
                                assert_ne!(
                                    node,
                                    FocusId::NewsProgressBento,
                                    "hidden NewsProgressBento must never be reachable ({ctx:?})"
                                );
                            }
                            if active_tab != DashboardTab::Pref
                                || active_pref_cat != PrefCategory::Personalization
                            {
                                assert!(
                                    !matches!(node, FocusId::PrefWallpaper(_)),
                                    "PrefWallpaper must only be reachable in Personalization ({ctx:?})"
                                );
                            }
                            if let FocusId::PrefItem(idx) = node {
                                assert!(
                                    idx < pref_item_count,
                                    "PrefItem({idx}) exceeded count {pref_item_count} ({ctx:?})"
                                );
                            }

                            // 3. Assert zero deadlocks: every reachable node can navigate back
                            // to the bottom bar within <= 10 D-pad presses!
                            let mut esc_seen = HashSet::new();
                            let mut esc_q = VecDeque::new();
                            esc_seen.insert(node);
                            esc_q.push_back((node, 0usize));
                            let mut reached_bottom = false;
                            while let Some((cur, depth)) = esc_q.pop_front() {
                                if matches!(
                                    cur,
                                    FocusId::BottomQuit
                                        | FocusId::BottomTab(_)
                                        | FocusId::BottomStartGame
                                ) {
                                    reached_bottom = true;
                                    break;
                                }
                                if depth >= 10 {
                                    continue;
                                }
                                for d in dirs {
                                    let nxt = next_dashboard_focus(cur, d, ctx);
                                    if esc_seen.insert(nxt) {
                                        esc_q.push_back((nxt, depth + 1));
                                    }
                                }
                            }
                            assert!(
                                reached_bottom,
                                "FOCUS DEADLOCK: node {node:?} cannot return to bottom bar ({ctx:?})"
                            );
                        }
                    }
                }
            }
        }
    }
}
