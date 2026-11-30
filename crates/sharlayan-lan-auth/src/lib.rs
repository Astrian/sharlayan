//! Ephemeral LAN HTTP companion login module for handheld credential & OTP entry.
//!
//! Security invariants:
//! 1. Never listens unless explicitly opened by the user on the login screen.
//! 2. Uses a CSPRNG one-time pairing token in the QR URL plus a 4-digit visual verification code.
//! 3. Encrypts credentials in the mobile browser via WebCrypto before POSTing over LAN.
//! 4. Immediately shuts down on first valid submission, user cancellation (`B`), or 180s timeout.

use std::time::Duration;

pub const DEFAULT_PAIRING_TIMEOUT: Duration = Duration::from_secs(180);

/// Metadata needed by the handheld UI to render the LAN Companion QR card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanPairingTicket {
    pub listen_port: u16,
    pub pairing_url: String,
    pub verification_pin: String,
    pub ttl: Duration,
}

impl LanPairingTicket {
    pub fn format_qr_url(lan_ip: &str, port: u16, one_time_token: &str) -> String {
        format!("http://{lan_ip}:{port}/pair/{one_time_token}")
    }
}
