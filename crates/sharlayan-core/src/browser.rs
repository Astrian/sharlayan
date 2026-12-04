//! Handheld-aware external URL and on-screen keyboard launcher.
//!
//! - In **Steam Gaming Mode (`gamescope`)**: invokes `steam steam://openurl/<url>` to activate
//!   Steam's built-in overlay/big-picture WebView (press `B` to return to Sharlayan), and
//!   `steam steam://open/keyboard` to summon the gamepad on-screen keyboard.
//! - In **Desktop Mode (KDE Plasma / GNOME)**: delegates to `xdg-open <url>`.

use std::env;
use std::process::{Command, Stdio};

/// Detects whether the active display server is `gamescope` (Steam Gaming Mode compositor).
pub fn is_gamescope_compositor() -> bool {
    if env::var_os("GAMESCOPE_WAYLAND_DISPLAY").is_some() {
        return true;
    }
    if let Ok(desktop) = env::var("XDG_CURRENT_DESKTOP") {
        if desktop.to_ascii_lowercase().contains("gamescope") {
            return true;
        }
    }
    false
}

/// Detects whether Sharlayan is running inside Steam Gaming Mode (`gamescope` / Big Picture).
pub fn is_steam_gaming_mode() -> bool {
    if is_gamescope_compositor() {
        return true;
    }
    if env::var("SteamDeck").ok().as_deref() == Some("1")
        || env::var("SteamTenfoot").ok().as_deref() == Some("1")
    {
        return true;
    }
    false
}

/// Opens an external HTTP/HTTPS link using Steam WebView in Gaming Mode or `xdg-open` on Desktop.
pub fn open_external_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err(format!("rejected non-HTTP(S) external URL: {trimmed}"));
    }

    if is_steam_gaming_mode() {
        let steam_uri = format!("steam://openurl/{trimmed}");
        if spawn_detached("steam", &[&steam_uri]).is_ok() {
            return Ok(());
        }
    }

    spawn_detached("xdg-open", &[trimmed])
        .map_err(|e| format!("failed to launch browser via xdg-open: {e}"))
}

/// Requests Steam's native gamepad on-screen keyboard when running in Gaming Mode.
pub fn open_steam_onscreen_keyboard() {
    if is_steam_gaming_mode() {
        let _ = spawn_detached("steam", &["steam://open/keyboard"]);
    }
}

fn spawn_detached(program: &str, args: &[&str]) -> std::io::Result<()> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}
