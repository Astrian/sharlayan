//! Native Handheld GUI (`iced 0.13` + pure-Rust Linux `evdev` Xbox controller navigation).
//!
//! Architecture & Hand-Editability Guide:
//! - [`theme`]: Color palettes (`PaletteTokens::light` / `dark`), font sizes, and widget styles.
//! - [`views`]: Pure stateless layout functions (`login.rs`, `dashboard.rs`, `bottom_bar.rs`, `modals.rs`).
//! - [`focus`]: 2D directional focus transitions for D-Pad / Left Stick navigation.
//! - [`gamepad`]: Zero-`libudev` `/dev/input/event*` Xbox controller poller for Bazzite handhelds.
//! - [`app`]: State machine, async background tasks, and supervisor handoff.

pub mod app;
pub mod focus;
pub mod gamepad;
pub mod mica;
pub mod qr_render;
pub mod theme;
pub mod views;

pub use app::{run_gui_once, GuiExitDecision, GuiLaunchConfig};
