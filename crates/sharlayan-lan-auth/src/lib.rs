//! Ephemeral LAN HTTP companion login module for handheld credential & OTP entry (v1 + v2).
//!
//! Security invariants:
//! 1. Never listens unless explicitly opened by the user on the login screen.
//! 2. v2 Mutual ECDH + Optical Key Pinning + 4-digit SAS verification:
//!    - QR URL embeds a 128-bit CSPRNG one-time pairing token plus `#spk=<base64url(server_pk)>`.
//!    - Browser generates an ephemeral X25519 keypair, verifies `#spk`, and calls `POST /api/handshake`.
//!    - Both sides independently derive the symmetric ChaCha20-Poly1305 session key `K_enc` AND
//!      the 4-digit Short Authentication String (`SAS`) from `X25519(sk, pk)` + transcript
//!      `(pair_token || client_pk || server_pk)` via `HKDF-SHA256`.
//!    - Single-client lock: once one client handshakes, any competing `clientPublicKey` gets `409 Conflict`.
//! 3. Multi-round E2EE session (`POST /api/action`) supporting the 5-step YouTube-on-TV UX:
//!    - Step 1: Confirm 4-digit SAS on phone (`confirm_sas`)
//!    - Step 2: Submit account (`submit_account`)
//!    - Step 3: Auto-trigger Daoyu 1-tap Push (`push_sent` / `poll_push` / `cancel_push`)
//!    - Step 4: Seamless fallback to password / 6-char alphanumeric Daoyu dynamic code
//!    - Step 5: Verify credentials on handheld & immediately tear down ephemeral TCP listener!
//! 4. Pluggable static frontend directory (`web/lan-auth/dist` or `SHARLAYAN_LAN_WEB_DIST`) with
//!    strict path-traversal protection and a self-contained v2 fallback page when `dist/` is absent.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::{
    STANDARD as B64, STANDARD_NO_PAD as B64_NOPAD, URL_SAFE as B64URL,
    URL_SAFE_NO_PAD as B64URL_NOPAD,
};
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hkdf::Hkdf;
use qrcode::QrCode;
use rand::RngCore;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const DEFAULT_PAIRING_TIMEOUT: Duration = Duration::from_secs(180);
/// Optional compile-time root SHA-256 hex digest pinning `lan-auth-dist/sha256sums.txt`.
pub const EMBEDDED_LAN_DIST_SHA256_HEX: Option<&str> = option_env!("SHARLAYAN_LAN_DIST_SHA256");

const HKDF_INFO_V1: &[u8] = b"sharlayan-lan-auth-v1";
const HKDF_PREFIX_V2_ENC: &[u8] = b"sharlayan-lan-v2-enc";
const HKDF_PREFIX_V2_SAS: &[u8] = b"sharlayan-lan-v2-sas";
const HTTP_REQUEST_DEADLINE: Duration = Duration::from_secs(5);
const MAX_CONCURRENT_LAN_CONNS: usize = 16;
const MAX_SEEN_V2_NONCES: usize = 512;
const MAX_STATIC_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_STATIC_BUNDLE_BYTES: usize = 16 * 1024 * 1024;
const MAX_STATIC_FILE_COUNT: usize = 128;

/// Metadata needed by the handheld UI / CLI to render the LAN Companion QR card.
#[derive(Clone, PartialEq, Eq)]
pub struct LanPairingTicket {
    pub listen_port: u16,
    pub pairing_url: String,
    pub pair_token: String,
    pub server_public_key_b64url: String,
    pub bundle_hash_b64url: String,
    /// Legacy v1 static PIN (in v2, the mutual ECDH 4-digit SAS is emitted on `LanUiEvent::HandshakeReady`).
    pub verification_pin: String,
    pub ttl: Duration,
}

impl fmt::Debug for LanPairingTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LanPairingTicket")
            .field("listen_port", &self.listen_port)
            .field("pairing_url", &"[REDACTED]")
            .field("pair_token", &"[REDACTED]")
            .field("server_public_key_b64url", &self.server_public_key_b64url)
            .field("bundle_hash_b64url", &self.bundle_hash_b64url)
            .field("verification_pin", &"[REDACTED]")
            .field("ttl", &self.ttl)
            .finish()
    }
}

impl LanPairingTicket {
    pub fn format_qr_url(lan_ip: &str, port: u16, one_time_token: &str) -> String {
        format!("http://{lan_ip}:{port}/pair/{one_time_token}")
    }

    pub fn format_qr_url_v2(
        lan_ip: &str,
        port: u16,
        one_time_token: &str,
        server_pub_b64url: &str,
    ) -> String {
        format!("http://{lan_ip}:{port}/pair/{one_time_token}#spk={server_pub_b64url}")
    }

    pub fn format_qr_url_v2_with_bundle(
        lan_ip: &str,
        port: u16,
        one_time_token: &str,
        server_pub_b64url: &str,
        bundle_hash_b64url: &str,
    ) -> String {
        if bundle_hash_b64url.is_empty() {
            Self::format_qr_url_v2(lan_ip, port, one_time_token, server_pub_b64url)
        } else {
            format!(
                "http://{lan_ip}:{port}/pair/{one_time_token}#spk={server_pub_b64url}&bh={bundle_hash_b64url}"
            )
        }
    }

    /// Renders the pairing URL as a high-contrast Unicode half-block QR code for terminal/CLI.
    pub fn render_terminal_qr(&self) -> Result<String, String> {
        let code = QrCode::new(self.pairing_url.as_bytes())
            .map_err(|e| format!("failed encoding LAN pairing QR: {e}"))?;
        let width = code.width();
        let colors = code.to_colors();
        let is_dark = |x: isize, y: isize| -> bool {
            if x < 0 || y < 0 || x as usize >= width || y as usize >= width {
                return false;
            }
            colors[y as usize * width + x as usize] == qrcode::Color::Dark
        };

        let quiet = 2isize;
        let mut out = String::new();
        let mut y = -quiet;
        let y_end = width as isize + quiet;
        let x_end = width as isize + quiet;
        while y < y_end {
            out.push_str("  ");
            for x in -quiet..x_end {
                let top_light = !is_dark(x, y);
                let bot_light = if y + 1 < y_end { !is_dark(x, y + 1) } else { false };
                match (top_light, bot_light) {
                    (true, true) => out.push('█'),
                    (true, false) => out.push('▀'),
                    (false, true) => out.push('▄'),
                    (false, false) => out.push(' '),
                }
            }
            out.push('\n');
            y += 2;
        }
        Ok(out)
    }
}

/// Decodes Standard or URL-Safe Base64 (with or without `=` padding).
pub fn decode_b64_flexible(input: &str) -> Result<Vec<u8>, String> {
    let s = input.trim();
    B64URL_NOPAD
        .decode(s)
        .or_else(|_| B64URL.decode(s))
        .or_else(|_| B64_NOPAD.decode(s))
        .or_else(|_| B64.decode(s))
        .map_err(|_| "invalid base64/base64url encoding".to_string())
}

// ============================================================================
// v2 Mutual ECDH + SAS + Multi-Round Encrypted Protocol
// ============================================================================

/// Derives the v2 symmetric AEAD key (`[u8; 32]`) and 4-digit SAS confirmation code (`"0000".."9999"`)
/// from an X25519 shared secret and the canonical `(pair_token, client_pk, server_pk)` transcript.
pub fn derive_v2_session_keys(
    my_secret: &StaticSecret,
    peer_public_bytes: &[u8; 32],
    pair_token: &str,
    client_public_bytes: &[u8; 32],
    server_public_bytes: &[u8; 32],
) -> Result<([u8; 32], String), String> {
    let shared = my_secret.diffie_hellman(&PublicKey::from(*peer_public_bytes));
    if shared.as_bytes().iter().all(|&b| b == 0) {
        return Err("rejected low-order X25519 public key".to_string());
    }

    let hk = Hkdf::<Sha256>::new(Some(pair_token.as_bytes()), shared.as_bytes());

    let mut enc_info = Vec::with_capacity(HKDF_PREFIX_V2_ENC.len() + 64);
    enc_info.extend_from_slice(HKDF_PREFIX_V2_ENC);
    enc_info.extend_from_slice(client_public_bytes);
    enc_info.extend_from_slice(server_public_bytes);

    let mut key = [0u8; 32];
    hk.expand(&enc_info, &mut key)
        .map_err(|_| "HKDF expand K_enc failed".to_string())?;

    let mut sas_info = Vec::with_capacity(HKDF_PREFIX_V2_SAS.len() + 64);
    sas_info.extend_from_slice(HKDF_PREFIX_V2_SAS);
    sas_info.extend_from_slice(client_public_bytes);
    sas_info.extend_from_slice(server_public_bytes);

    let mut sas_raw = [0u8; 4];
    hk.expand(&sas_info, &mut sas_raw)
        .map_err(|_| "HKDF expand SAS failed".to_string())?;
    let sas_num = u32::from_be_bytes(sas_raw) % 10_000;
    let sas_code = format!("{sas_num:04}");

    Ok((key, sas_code))
}

/// Encrypted message frame used on `/pair/<token>/api/action` (both request & response).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct V2CipherFrame {
    pub nonce: String,
    pub ciphertext: String,
}

pub fn encrypt_v2_json<T: Serialize>(
    session_key: &[u8; 32],
    payload: &T,
) -> Result<V2CipherFrame, String> {
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    encrypt_v2_json_with_nonce(session_key, &nonce_bytes, payload)
}

pub fn encrypt_v2_json_with_nonce<T: Serialize>(
    session_key: &[u8; 32],
    nonce_bytes: &[u8; 12],
    payload: &T,
) -> Result<V2CipherFrame, String> {
    let cipher = ChaCha20Poly1305::new(session_key.into());
    let mut plaintext =
        serde_json::to_vec(payload).map_err(|e| format!("serialize v2 payload: {e}"))?;
    let ct_res = cipher.encrypt(Nonce::from_slice(nonce_bytes), plaintext.as_ref());
    plaintext.zeroize();
    let ciphertext = ct_res.map_err(|_| "v2 AEAD encryption failed".to_string())?;

    Ok(V2CipherFrame {
        nonce: B64URL_NOPAD.encode(nonce_bytes),
        ciphertext: B64URL_NOPAD.encode(ciphertext),
    })
}

pub fn decrypt_v2_json<T: DeserializeOwned>(
    session_key: &[u8; 32],
    frame: &V2CipherFrame,
) -> Result<T, String> {
    decrypt_v2_json_with_nonce(session_key, frame).map(|(parsed, _)| parsed)
}

fn decode_v2_nonce(frame: &V2CipherFrame) -> Result<[u8; 12], String> {
    let nonce_vec = decode_b64_flexible(&frame.nonce)?;
    nonce_vec
        .try_into()
        .map_err(|_| "v2 nonce must be 12 bytes".to_string())
}

fn decrypt_v2_json_with_nonce<T: DeserializeOwned>(
    session_key: &[u8; 32],
    frame: &V2CipherFrame,
) -> Result<(T, [u8; 12]), String> {
    let nonce_arr = decode_v2_nonce(frame)?;
    let ciphertext = decode_b64_flexible(&frame.ciphertext)?;

    let cipher = ChaCha20Poly1305::new(session_key.into());
    let mut plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce_arr), ciphertext.as_ref())
        .map_err(|_| "v2 AEAD decryption failed".to_string())?;
    let parsed = serde_json::from_slice::<T>(&plaintext)
        .map_err(|e| format!("invalid decrypted v2 JSON: {e}"));
    plaintext.zeroize();
    parsed.map(|val| (val, nonce_arr))
}

/// Channel selected (explicitly or via format heuristics) for Step 4/5 secret submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CredentialChannel {
    /// Automatically infer from length & character class (`^[A-Za-z0-9]{6}$` -> `DaoyuOtp`, else `Password`).
    #[default]
    Auto,
    /// 6-character alphanumeric Daoyu App dynamic code (e.g. `BSTFMV`).
    DaoyuOtp,
    /// Static password (autofilled by mobile password manager).
    Password,
}

/// Classifies a user-entered secret into `DaoyuOtp` (exact 6 ASCII alphanumeric chars) vs `Password`.
pub fn classify_credential_channel(secret: &str) -> CredentialChannel {
    let compact: String = secret.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() == 6 && compact.chars().all(|c| c.is_ascii_alphanumeric()) {
        CredentialChannel::DaoyuOtp
    } else {
        CredentialChannel::Password
    }
}

/// Client-to-handheld encrypted action in the 5-step login flow.
#[derive(Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LanClientAction {
    /// Step 1: User confirmed the 4-digit SAS matches the handheld display.
    ConfirmSas,
    /// Step 2: User submitted login username/phone/email -> triggers Step 3 Daoyu 1-tap Push.
    SubmitAccount { account: String },
    /// Step 3b: Poll Daoyu 1-tap Push confirmation status.
    PollPush,
    /// Step 3c: Cancel Daoyu Push and switch manually to Step 4 password/OTP input.
    CancelPush,
    /// Step 4 & 5: Submit password or 6-char Daoyu dynamic code.
    SubmitCredential {
        #[zeroize(skip)]
        #[serde(default)]
        channel: CredentialChannel,
        secret: String,
    },
}

impl fmt::Debug for LanClientAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConfirmSas => write!(f, "ConfirmSas"),
            Self::SubmitAccount { account } => f
                .debug_struct("SubmitAccount")
                .field("account_len", &account.len())
                .finish(),
            Self::PollPush => write!(f, "PollPush"),
            Self::CancelPush => write!(f, "CancelPush"),
            Self::SubmitCredential { channel, .. } => f
                .debug_struct("SubmitCredential")
                .field("channel", channel)
                .field("secret", &"[REDACTED]")
                .finish(),
        }
    }
}

/// Handheld-to-client encrypted response in the 5-step login flow.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LanServerResponse {
    SasConfirmed,
    PushSent {
        #[serde(rename = "accountMasked")]
        account_masked: String,
        #[serde(rename = "serialNum")]
        serial_num: String,
    },
    PushPending,
    FallbackPassword {
        #[serde(rename = "accountMasked")]
        account_masked: String,
        reason: String,
    },
    NeedSecondaryOtp {
        #[serde(rename = "accountMasked")]
        account_masked: String,
        prompt: String,
    },
    RetryError {
        message: String,
    },
    Authenticated {
        #[serde(rename = "accountMasked")]
        account_masked: String,
    },
}

pub enum AccountStepOutcome {
    PushSent {
        account_masked: String,
        serial_num: String,
    },
    FallbackPassword {
        account_masked: String,
        reason: String,
    },
}

pub enum PushPollStepOutcome<T> {
    Pending,
    FallbackPassword {
        account_masked: String,
        reason: String,
    },
    Authenticated {
        account_masked: String,
        output: T,
    },
}

pub enum CredentialStepOutcome<T> {
    Authenticated {
        account_masked: String,
        output: T,
    },
    NeedSecondaryOtp {
        account_masked: String,
        prompt: String,
    },
    RetryError {
        message: String,
    },
}

/// Region-agnostic backend trait executed on the handheld during the v2 multi-round LAN session.
pub trait LanAuthBackend: Send + Sync + 'static {
    type Output: Send + 'static;

    fn begin_account(&self, account: &str) -> Result<AccountStepOutcome, String>;
    fn poll_push(&self) -> Result<PushPollStepOutcome<Self::Output>, String>;
    fn cancel_push(&self) -> AccountStepOutcome;
    fn submit_credential(
        &self,
        channel: CredentialChannel,
        secret: &str,
    ) -> Result<CredentialStepOutcome<Self::Output>, String>;
}

/// Real-time UI notifications emitted to the handheld screen / CLI while the phone interacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanUiEvent {
    HandshakeReady { sas_code: String },
    SasConfirmed,
    PushTriggered {
        account_masked: String,
        serial_num: String,
    },
    FallbackToPassword {
        account_masked: String,
        reason: String,
    },
    NeedSecondaryOtp {
        account_masked: String,
    },
    Authenticated {
        account_masked: String,
    },
}

pub enum LanV2SessionResult<T> {
    Authenticated(T),
    Cancelled,
    TimedOut,
}

#[derive(Deserialize)]
struct HandshakeRequest {
    #[serde(rename = "clientPublicKey")]
    client_public_key: String,
}

struct HandshakeLockState {
    client_public_bytes: [u8; 32],
    session_key: [u8; 32],
    sas_code: String,
    sas_confirmed: bool,
    completed: bool,
    seen_nonces: HashSet<[u8; 12]>,
}

impl Drop for HandshakeLockState {
    fn drop(&mut self) {
        self.session_key.zeroize();
        self.sas_code.zeroize();
    }
}

struct VerifiedWebDist {
    assets: HashMap<String, (&'static str, Vec<u8>)>,
    bundle_hash_b64url: String,
}

#[derive(Clone)]
struct AllowedHttpAuthority {
    allowed_hosts_lower: Vec<String>,
    listen_port: u16,
}

impl AllowedHttpAuthority {
    fn new(bind_ip: IpAddr, display_lan_ip: &str, listen_port: u16) -> Self {
        let mut hosts = Vec::with_capacity(4);
        let disp = display_lan_ip.trim().trim_matches(['[', ']']).to_ascii_lowercase();
        if !disp.is_empty() {
            hosts.push(disp.clone());
        }
        if !bind_ip.is_unspecified() {
            let b = bind_ip.to_string().to_ascii_lowercase();
            if !hosts.contains(&b) {
                hosts.push(b);
            }
        }
        let is_local = bind_ip.is_loopback()
            || disp == "127.0.0.1"
            || disp == "::1"
            || disp == "localhost";
        if is_local {
            for alias in ["localhost", "127.0.0.1", "::1"] {
                let s = alias.to_string();
                if !hosts.contains(&s) {
                    hosts.push(s);
                }
            }
        }
        Self {
            allowed_hosts_lower: hosts,
            listen_port,
        }
    }

    fn is_allowed_host(&self, raw_host_hdr: &str) -> bool {
        let trimmed = raw_host_hdr.trim();
        if trimmed.is_empty() {
            return false;
        }
        let (host_part, port_opt) = if let Some(rest) = trimmed.strip_prefix('[') {
            let Some((ipv6, after)) = rest.split_once(']') else {
                return false;
            };
            if after.is_empty() {
                (ipv6, None)
            } else if let Some(p_str) = after.strip_prefix(':') {
                let Ok(p) = p_str.parse::<u16>() else {
                    return false;
                };
                (ipv6, Some(p))
            } else {
                return false;
            }
        } else if let Some((h, p_str)) = trimmed.rsplit_once(':') {
            if h.contains(':') {
                (trimmed, None)
            } else {
                let Ok(p) = p_str.parse::<u16>() else {
                    return false;
                };
                (h, Some(p))
            }
        } else {
            (trimmed, None)
        };

        if let Some(p) = port_opt {
            if p != self.listen_port {
                return false;
            }
        }
        let host_lower = host_part.to_ascii_lowercase();
        self.allowed_hosts_lower.iter().any(|h| h == &host_lower)
    }

    fn is_allowed_origin(&self, raw_origin: &str) -> bool {
        let Some(rest) = raw_origin.trim().strip_prefix("http://") else {
            return false;
        };
        if rest.contains('/') || rest.contains('?') || rest.contains('#') {
            return false;
        }
        self.is_allowed_host(rest)
    }
}

struct ActiveConnGuard(Arc<AtomicUsize>);
impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Ephemeral multi-round LAN HTTP companion server (v2 protocol).
pub struct EphemeralLanAuthV2Session<T: Send + 'static> {
    ticket: LanPairingTicket,
    cancel_flag: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<Result<LanV2SessionResult<T>, String>>>,
}

impl<T: Send + 'static> EphemeralLanAuthV2Session<T> {
    pub fn start<B, F>(
        bind_ip: IpAddr,
        display_lan_ip: &str,
        ttl: Duration,
        backend: B,
        web_dist_dir: Option<PathBuf>,
        on_event: F,
    ) -> Result<Self, String>
    where
        B: LanAuthBackend<Output = T>,
        F: Fn(LanUiEvent) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind(SocketAddr::new(bind_ip, 0))
            .map_err(|e| format!("failed to bind ephemeral LAN port: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("failed setting nonblocking listener: {e}"))?;
        let listen_port = listener
            .local_addr()
            .map_err(|e| format!("failed reading bound port: {e}"))?
            .port();

        let mut rng = rand::thread_rng();
        let mut token_bytes = [0u8; 16];
        rng.fill_bytes(&mut token_bytes);
        let pair_token: String = token_bytes.iter().map(|b| format!("{b:02x}")).collect();

        let server_secret = StaticSecret::random_from_rng(&mut rng);
        let server_public = PublicKey::from(&server_secret);
        let server_pub_bytes = *server_public.as_bytes();
        let server_pub_b64url = B64URL_NOPAD.encode(server_pub_bytes);

        let verified_dist = match web_dist_dir {
            Some(explicit_dir) => load_verified_web_dist(&explicit_dir, false),
            None => discover_and_load_default_web_dist(),
        };
        let bundle_hash_b64url = verified_dist
            .as_ref()
            .map(|d| d.bundle_hash_b64url.clone())
            .unwrap_or_else(fallback_html_bundle_hash_b64url);

        let pairing_url = LanPairingTicket::format_qr_url_v2_with_bundle(
            display_lan_ip,
            listen_port,
            &pair_token,
            &server_pub_b64url,
            &bundle_hash_b64url,
        );
        let ticket = LanPairingTicket {
            listen_port,
            pairing_url,
            pair_token: pair_token.clone(),
            server_public_key_b64url: server_pub_b64url.clone(),
            bundle_hash_b64url: bundle_hash_b64url.clone(),
            verification_pin: "----".to_string(),
            ttl,
        };

        let authority = AllowedHttpAuthority::new(bind_ip, display_lan_ip, listen_port);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_clone = Arc::clone(&cancel_flag);

        let worker = thread::spawn(move || {
            run_v2_http_loop(
                listener,
                authority,
                pair_token,
                server_secret,
                server_pub_bytes,
                server_pub_b64url,
                bundle_hash_b64url,
                ttl,
                cancel_clone,
                Arc::new(backend),
                verified_dist,
                Arc::new(on_event),
            )
        });

        Ok(Self {
            ticket,
            cancel_flag,
            worker: Some(worker),
        })
    }

    pub fn ticket(&self) -> &LanPairingTicket {
        &self.ticket
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel_flag)
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    pub fn wait(mut self) -> Result<LanV2SessionResult<T>, String> {
        if let Some(handle) = self.worker.take() {
            handle
                .join()
                .map_err(|_| "LAN companion v2 worker thread panicked".to_string())?
        } else {
            Ok(LanV2SessionResult::Cancelled)
        }
    }
}

impl<T: Send + 'static> Drop for EphemeralLanAuthV2Session<T> {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn fallback_html_bundle_hash_b64url() -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"sharlayan-fallback-v2\0");
    hasher.update(MOBILE_V2_FALLBACK_HTML.as_bytes());
    B64URL_NOPAD.encode(hasher.finalize())
}

fn discover_and_load_default_web_dist() -> Option<VerifiedWebDist> {
    let mut candidates = Vec::with_capacity(7);
    if let Some(env_dir) = std::env::var_os("SHARLAYAN_LAN_WEB_DIST") {
        candidates.push(PathBuf::from(env_dir));
    }
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            candidates.push(exe_dir.join("lan-auth-dist"));
            candidates.push(exe_dir.join("web/lan-auth/dist"));
        }
    }
    if let Some(xdg_data) = std::env::var_os("XDG_DATA_HOME") {
        candidates.push(PathBuf::from(xdg_data).join("sharlayan/lan-auth"));
    } else if let Some(home) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(home).join(".local/share/sharlayan/lan-auth"));
    }
    if cfg!(debug_assertions) {
        candidates.push(PathBuf::from("web/lan-auth/dist"));
    }
    candidates.push(PathBuf::from("/usr/share/sharlayan/lan-auth"));

    candidates
        .into_iter()
        .find_map(|p| load_verified_web_dist(&p, true))
}

fn mime_for_static_path(rel_path: &str) -> &'static str {
    match Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "eot" => "application/vnd.ms-fontobject",
        _ => "application/octet-stream",
    }
}

fn sanitize_manifest_rel_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches("./").trim_start_matches('/');
    if trimmed.is_empty() || trimmed == "sha256sums.txt" || trimmed.contains('\\') {
        return None;
    }
    let rel = Path::new(trimmed);
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => parts.push(seg.to_str()?),
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

fn read_nonsymlink_file_under_root(dist_root: &Path, clean_rel: &str) -> Option<Vec<u8>> {
    let mut cur = dist_root.to_path_buf();
    let segments: Vec<&str> = clean_rel.split('/').collect();
    for (idx, seg) in segments.iter().enumerate() {
        cur.push(seg);
        let sym_meta = fs::symlink_metadata(&cur).ok()?;
        if sym_meta.file_type().is_symlink() {
            return None;
        }
        let is_last = idx + 1 == segments.len();
        if is_last {
            if !sym_meta.is_file() || sym_meta.len() > MAX_STATIC_FILE_BYTES {
                return None;
            }
        } else if !sym_meta.is_dir() {
            return None;
        }
    }
    let bytes = fs::read(&cur).ok()?;
    if bytes.len() as u64 > MAX_STATIC_FILE_BYTES {
        return None;
    }
    Some(bytes)
}

fn load_verified_web_dist(dist_root: &Path, is_auto_discovered: bool) -> Option<VerifiedWebDist> {
    load_verified_web_dist_with_pin(dist_root, is_auto_discovered, EMBEDDED_LAN_DIST_SHA256_HEX)
}

fn load_verified_web_dist_with_pin(
    dist_root: &Path,
    is_auto_discovered: bool,
    pinned_manifest_sha256: Option<&str>,
) -> Option<VerifiedWebDist> {
    let root_meta = fs::symlink_metadata(dist_root).ok()?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return None;
    }

    let sums_path = dist_root.join("sha256sums.txt");
    let sums_meta = fs::symlink_metadata(&sums_path).ok()?;
    if sums_meta.file_type().is_symlink() || !sums_meta.is_file() || sums_meta.len() > 256 * 1024 {
        return None;
    }
    let sums_bytes = fs::read(&sums_path).ok()?;

    if is_auto_discovered {
        if let Some(pinned_hex) = pinned_manifest_sha256
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let actual_manifest_hex = hex_lower(&Sha256::digest(&sums_bytes));
            if !actual_manifest_hex.eq_ignore_ascii_case(pinned_hex) {
                return None;
            }
        }
    }

    let sums_text = std::str::from_utf8(&sums_bytes).ok()?;
    let mut manifest_entries: Vec<(String, String)> = Vec::new();
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hex_hash = parts.next()?;
        let raw_rel = parts.next()?;
        if parts.next().is_some()
            || hex_hash.len() != 64
            || !hex_hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        let clean_rel = sanitize_manifest_rel_path(raw_rel.trim_start_matches('*'))?;
        manifest_entries.push((clean_rel, hex_hash.to_ascii_lowercase()));
        if manifest_entries.len() > MAX_STATIC_FILE_COUNT {
            return None;
        }
    }

    if manifest_entries.is_empty() {
        return None;
    }
    manifest_entries.sort_by(|a, b| a.0.cmp(&b.0));
    if manifest_entries.windows(2).any(|w| w[0].0 == w[1].0) {
        return None;
    }
    if !manifest_entries.iter().any(|(rel, _)| rel == "index.html") {
        return None;
    }

    let mut total_bytes = 0usize;
    let mut assets = HashMap::with_capacity(manifest_entries.len());
    let mut bundle_hasher = Sha256::new();
    bundle_hasher.update(b"sharlayan-dist-v2\0");

    for (rel_path, expected_hex) in manifest_entries {
        let bytes = read_nonsymlink_file_under_root(dist_root, &rel_path)?;
        total_bytes = total_bytes.checked_add(bytes.len())?;
        if total_bytes > MAX_STATIC_BUNDLE_BYTES {
            return None;
        }
        let digest = Sha256::digest(&bytes);
        if hex_lower(&digest) != expected_hex {
            return None;
        }
        bundle_hasher.update(rel_path.as_bytes());
        bundle_hasher.update([0u8]);
        bundle_hasher.update(digest);
        bundle_hasher.update(b"\n");
        assets.insert(rel_path.clone(), (mime_for_static_path(&rel_path), bytes));
    }

    Some(VerifiedWebDist {
        assets,
        bundle_hash_b64url: B64URL_NOPAD.encode(bundle_hasher.finalize()),
    })
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

#[allow(clippy::too_many_arguments)]
fn run_v2_http_loop<B, F>(
    listener: TcpListener,
    authority: AllowedHttpAuthority,
    pair_token: String,
    server_secret: StaticSecret,
    server_pub_bytes: [u8; 32],
    server_pub_b64url: String,
    bundle_hash_b64url: String,
    ttl: Duration,
    cancel_flag: Arc<AtomicBool>,
    backend: Arc<B>,
    web_dist: Option<VerifiedWebDist>,
    on_event: Arc<F>,
) -> Result<LanV2SessionResult<B::Output>, String>
where
    B: LanAuthBackend,
    F: Fn(LanUiEvent) + Send + Sync + 'static,
{
    let deadline = Instant::now() + ttl;
    let shared_authority = Arc::new(authority);
    let shared_token = Arc::new(pair_token);
    let shared_secret = Arc::new(server_secret);
    let shared_pub_b64url = Arc::new(server_pub_b64url);
    let shared_bundle_hash = Arc::new(bundle_hash_b64url);
    let shared_dist = Arc::new(web_dist);
    let lock_state: Arc<Mutex<Option<HandshakeLockState>>> = Arc::new(Mutex::new(None));
    let action_gate: Arc<Mutex<()>> = Arc::new(Mutex::new(()));
    let active_conns = Arc::new(AtomicUsize::new(0));
    let (done_tx, done_rx) = mpsc::channel::<B::Output>();

    let outcome = loop {
        if let Ok(output) = done_rx.try_recv() {
            break Ok(LanV2SessionResult::Authenticated(output));
        }
        if cancel_flag.load(Ordering::SeqCst) {
            break Ok(LanV2SessionResult::Cancelled);
        }
        if Instant::now() >= deadline {
            break Ok(LanV2SessionResult::TimedOut);
        }

        match listener.accept() {
            Ok((mut stream, _peer)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                if active_conns.load(Ordering::Acquire) >= MAX_CONCURRENT_LAN_CONNS {
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
                    let _ = write_http_response(
                        &mut stream,
                        "503 Service Unavailable",
                        "text/plain; charset=utf-8",
                        b"Too Many Concurrent Connections",
                    );
                    continue;
                }
                let _ = stream.set_read_timeout(Some(HTTP_REQUEST_DEADLINE));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                active_conns.fetch_add(1, Ordering::AcqRel);
                let conn_guard = ActiveConnGuard(Arc::clone(&active_conns));

                let remaining = deadline
                    .saturating_duration_since(Instant::now())
                    .as_secs();
                let auth_chk = Arc::clone(&shared_authority);
                let tok = Arc::clone(&shared_token);
                let sec = Arc::clone(&shared_secret);
                let pub_b64url = Arc::clone(&shared_pub_b64url);
                let bh = Arc::clone(&shared_bundle_hash);
                let dist = Arc::clone(&shared_dist);
                let hs_lock = Arc::clone(&lock_state);
                let act_gate = Arc::clone(&action_gate);
                let b_ref = Arc::clone(&backend);
                let ev_ref = Arc::clone(&on_event);
                let tx_conn = done_tx.clone();

                thread::spawn(move || {
                    let _guard = conn_guard;
                    if let Some(final_out) = handle_v2_http_conn(
                        &mut stream,
                        &auth_chk,
                        &tok,
                        &sec,
                        &server_pub_bytes,
                        &pub_b64url,
                        &bh,
                        remaining,
                        dist.as_ref().as_ref(),
                        &hs_lock,
                        &act_gate,
                        b_ref.as_ref(),
                        ev_ref.as_ref(),
                    ) {
                        let _ = tx_conn.send(final_out);
                    }
                });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                break Err(format!("LAN v2 listener accept error: {e}"));
            }
        }
    };

    drop(listener);
    outcome
}

#[allow(clippy::too_many_arguments)]
fn handle_v2_http_conn<B, F>(
    stream: &mut TcpStream,
    authority: &AllowedHttpAuthority,
    pair_token: &str,
    server_secret: &StaticSecret,
    server_pub_bytes: &[u8; 32],
    server_pub_b64url: &str,
    bundle_hash_b64url: &str,
    remaining_secs: u64,
    web_dist: Option<&VerifiedWebDist>,
    hs_lock: &Mutex<Option<HandshakeLockState>>,
    action_gate: &Mutex<()>,
    backend: &B,
    on_event: &F,
) -> Option<B::Output>
where
    B: LanAuthBackend,
    F: Fn(LanUiEvent),
{
    let req = read_http_request(stream, Some(authority))?;
    let method = req.method;
    let path = req.path;
    let body_bytes = req.body_bytes;

    let base_prefix = format!("/pair/{pair_token}");
    let meta_route = format!("{base_prefix}/api/meta");
    let hs_route = format!("{base_prefix}/api/handshake");
    let action_route = format!("{base_prefix}/api/action");

    // 1. Static asset serving from verified in-memory snapshot when `dist` is available.
    // Token-prefixed paths (`/pair/<token>/...`) may read any verified static asset; unprefixed root
    // asset requests emitted by Vite bundles are strictly limited to `assets/*` and `sharlayan.svg`
    // (never `index.html`), preventing tokenless entry-page enumeration on the LAN.
    if method == "GET" && path != base_prefix && path != format!("{base_prefix}/") {
        if let Some(dist_bundle) = web_dist {
            let rel_candidate = if let Some(rel) = path.strip_prefix(&format!("{base_prefix}/")) {
                Some(rel)
            } else {
                path.strip_prefix('/')
                    .filter(|&rel| rel.starts_with("assets/") || rel == "sharlayan.svg")
            };
            if let Some(rel) = rel_candidate {
                if let Some(clean_rel) = sanitize_manifest_rel_path(rel) {
                    if let Some((mime, bytes)) = dist_bundle.assets.get(&clean_rel) {
                        let _ = write_http_response(stream, "200 OK", mime, bytes);
                        return None;
                    }
                }
            }
        }
    }

    // 2. Entry HTML page (`GET /pair/<token>`)
    if method == "GET" && (path == base_prefix || path == format!("{base_prefix}/")) {
        if let Some(dist_bundle) = web_dist {
            if let Some((mime, bytes)) = dist_bundle.assets.get("index.html") {
                let _ = write_http_response(stream, "200 OK", mime, bytes);
                return None;
            }
        }
        let html = render_v2_fallback_html(pair_token, server_pub_b64url, remaining_secs);
        let _ = write_http_response(stream, "200 OK", "text/html; charset=utf-8", html.as_bytes());
        return None;
    }

    // 3. Public session metadata (`GET /pair/<token>/api/meta`)
    if method == "GET" && path == meta_route {
        let meta_json = serde_json::json!({
            "ok": true,
            "protocol": "v2",
            "ttlSeconds": remaining_secs,
            "serverPublicKey": server_pub_b64url,
            "bundleHash": bundle_hash_b64url,
        });
        let body = serde_json::to_vec(&meta_json).unwrap_or_default();
        let _ = write_http_response(stream, "200 OK", "application/json; charset=utf-8", &body);
        return None;
    }

    // 4. Mutual ECDH Handshake (`POST /pair/<token>/api/handshake`)
    if method == "POST" && path == hs_route {
        let Ok(hs_req) = serde_json::from_slice::<HandshakeRequest>(&body_bytes) else {
            let _ = write_http_response(
                stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"invalid handshake JSON"}"#,
            );
            return None;
        };
        let Ok(client_pk_vec) = decode_b64_flexible(&hs_req.client_public_key) else {
            let _ = write_http_response(
                stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"invalid clientPublicKey encoding"}"#,
            );
            return None;
        };
        let Ok(client_pk_arr): Result<[u8; 32], _> = client_pk_vec.try_into() else {
            let _ = write_http_response(
                stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"clientPublicKey must be 32 bytes"}"#,
            );
            return None;
        };

        let mut guard = match hs_lock.lock() {
            Ok(g) => g,
            Err(_) => return None,
        };

        if let Some(ref existing) = *guard {
            if existing.client_public_bytes != client_pk_arr {
                let _ = write_http_response(
                    stream,
                    "409 Conflict",
                    "application/json; charset=utf-8",
                    br#"{"ok":false,"error":"pairing session already locked to another device"}"#,
                );
                return None;
            }
            if existing.completed {
                let _ = write_http_response(
                    stream,
                    "410 Gone",
                    "application/json; charset=utf-8",
                    br#"{"ok":false,"error":"session already completed"}"#,
                );
                return None;
            }
            let resp = serde_json::json!({
                "ok": true,
                "serverPublicKey": server_pub_b64url,
                "bundleHash": bundle_hash_b64url,
                "ttlSeconds": remaining_secs,
            });
            let _ = write_http_response(
                stream,
                "200 OK",
                "application/json; charset=utf-8",
                &serde_json::to_vec(&resp).unwrap_or_default(),
            );
            return None;
        }

        let Ok((session_key, sas_code)) = derive_v2_session_keys(
            server_secret,
            &client_pk_arr,
            pair_token,
            &client_pk_arr,
            server_pub_bytes,
        ) else {
            let _ = write_http_response(
                stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"key derivation rejected"}"#,
            );
            return None;
        };

        let sas_for_event = sas_code.clone();
        *guard = Some(HandshakeLockState {
            client_public_bytes: client_pk_arr,
            session_key,
            sas_code,
            sas_confirmed: false,
            completed: false,
            seen_nonces: HashSet::with_capacity(16),
        });
        drop(guard);

        on_event(LanUiEvent::HandshakeReady {
            sas_code: sas_for_event,
        });

        let resp = serde_json::json!({
            "ok": true,
            "serverPublicKey": server_pub_b64url,
            "bundleHash": bundle_hash_b64url,
            "ttlSeconds": remaining_secs,
        });
        let _ = write_http_response(
            stream,
            "200 OK",
            "application/json; charset=utf-8",
            &serde_json::to_vec(&resp).unwrap_or_default(),
        );
        return None;
    }

    // 5. Encrypted Multi-Round Session Action (`POST /pair/<token>/api/action`)
    if method == "POST" && path == action_route {
        let Ok(frame) = serde_json::from_slice::<V2CipherFrame>(&body_bytes) else {
            let _ = write_http_response(
                stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"invalid cipher frame"}"#,
            );
            return None;
        };
        let Ok(candidate_nonce) = decode_v2_nonce(&frame) else {
            let _ = write_http_response(
                stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"v2 nonce must be 12 bytes"}"#,
            );
            return None;
        };

        // Serialize `/api/action` per session so concurrent submissions cannot double-fire CAS
        // requests or race on `completed` / `seen_nonces`.
        let Ok(_action_serial) = action_gate.lock() else {
            return None;
        };

        let (mut session_key, sas_confirmed) = {
            let Ok(guard) = hs_lock.lock() else {
                return None;
            };
            let Some(ref st) = *guard else {
                let _ = write_http_response(
                    stream,
                    "403 Forbidden",
                    "application/json; charset=utf-8",
                    br#"{"ok":false,"error":"handshake required first"}"#,
                );
                return None;
            };
            if st.completed {
                let _ = write_http_response(
                    stream,
                    "410 Gone",
                    "application/json; charset=utf-8",
                    br#"{"ok":false,"error":"session already completed"}"#,
                );
                return None;
            }
            if st.seen_nonces.contains(&candidate_nonce) {
                let _ = write_http_response(
                    stream,
                    "400 Bad Request",
                    "application/json; charset=utf-8",
                    br#"{"ok":false,"error":"replayed AEAD frame rejected"}"#,
                );
                return None;
            }
            (st.session_key, st.sas_confirmed)
        };

        let Ok((action, verified_nonce)) =
            decrypt_v2_json_with_nonce::<LanClientAction>(&session_key, &frame)
        else {
            session_key.zeroize();
            let _ = write_http_response(
                stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"AEAD tag verification failed"}"#,
            );
            return None;
        };

        // Commit authenticated nonce before dispatching side effects (unauthenticated frames never
        // reach this point, preventing unauthenticated nonce-table exhaustion).
        {
            let Ok(mut guard) = hs_lock.lock() else {
                session_key.zeroize();
                return None;
            };
            let Some(ref mut st) = *guard else {
                session_key.zeroize();
                return None;
            };
            if st.completed {
                session_key.zeroize();
                let _ = write_http_response(
                    stream,
                    "410 Gone",
                    "application/json; charset=utf-8",
                    br#"{"ok":false,"error":"session already completed"}"#,
                );
                return None;
            }
            if st.seen_nonces.len() >= MAX_SEEN_V2_NONCES || !st.seen_nonces.insert(verified_nonce)
            {
                session_key.zeroize();
                let _ = write_http_response(
                    stream,
                    "400 Bad Request",
                    "application/json; charset=utf-8",
                    br#"{"ok":false,"error":"replayed or exhausted AEAD nonce"}"#,
                );
                return None;
            }
        }

        if !matches!(action, LanClientAction::ConfirmSas) && !sas_confirmed {
            session_key.zeroize();
            let _ = write_http_response(
                stream,
                "403 Forbidden",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"SAS confirmation required before submitting credentials"}"#,
            );
            return None;
        }

        let mut finished_output: Option<B::Output> = None;
        let server_reply = match action {
            LanClientAction::ConfirmSas => {
                if let Ok(mut guard) = hs_lock.lock() {
                    if let Some(ref mut st) = *guard {
                        st.sas_confirmed = true;
                    }
                }
                on_event(LanUiEvent::SasConfirmed);
                LanServerResponse::SasConfirmed
            }
            LanClientAction::SubmitAccount { ref account } => match backend.begin_account(account) {
                Ok(AccountStepOutcome::PushSent {
                    account_masked,
                    serial_num,
                }) => {
                    on_event(LanUiEvent::PushTriggered {
                        account_masked: account_masked.clone(),
                        serial_num: serial_num.clone(),
                    });
                    LanServerResponse::PushSent {
                        account_masked,
                        serial_num,
                    }
                }
                Ok(AccountStepOutcome::FallbackPassword {
                    account_masked,
                    reason,
                }) => {
                    on_event(LanUiEvent::FallbackToPassword {
                        account_masked: account_masked.clone(),
                        reason: reason.clone(),
                    });
                    LanServerResponse::FallbackPassword {
                        account_masked,
                        reason,
                    }
                }
                Err(msg) => LanServerResponse::RetryError { message: msg },
            },
            LanClientAction::PollPush => match backend.poll_push() {
                Ok(PushPollStepOutcome::Pending) => LanServerResponse::PushPending,
                Ok(PushPollStepOutcome::FallbackPassword {
                    account_masked,
                    reason,
                }) => {
                    on_event(LanUiEvent::FallbackToPassword {
                        account_masked: account_masked.clone(),
                        reason: reason.clone(),
                    });
                    LanServerResponse::FallbackPassword {
                        account_masked,
                        reason,
                    }
                }
                Ok(PushPollStepOutcome::Authenticated {
                    account_masked,
                    output,
                }) => {
                    let newly_completed = if let Ok(mut guard) = hs_lock.lock() {
                        if let Some(ref mut st) = *guard {
                            if st.completed {
                                false
                            } else {
                                st.completed = true;
                                true
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if !newly_completed {
                        session_key.zeroize();
                        let _ = write_http_response(
                            stream,
                            "410 Gone",
                            "application/json; charset=utf-8",
                            br#"{"ok":false,"error":"session already completed"}"#,
                        );
                        return None;
                    }
                    on_event(LanUiEvent::Authenticated {
                        account_masked: account_masked.clone(),
                    });
                    finished_output = Some(output);
                    LanServerResponse::Authenticated { account_masked }
                }
                Err(msg) => LanServerResponse::RetryError { message: msg },
            },
            LanClientAction::CancelPush => match backend.cancel_push() {
                AccountStepOutcome::FallbackPassword {
                    account_masked,
                    reason,
                } => {
                    on_event(LanUiEvent::FallbackToPassword {
                        account_masked: account_masked.clone(),
                        reason: reason.clone(),
                    });
                    LanServerResponse::FallbackPassword {
                        account_masked,
                        reason,
                    }
                }
                AccountStepOutcome::PushSent {
                    account_masked,
                    serial_num,
                } => LanServerResponse::PushSent {
                    account_masked,
                    serial_num,
                },
            },
            LanClientAction::SubmitCredential { channel, ref secret } => {
                match backend.submit_credential(channel, secret) {
                    Ok(CredentialStepOutcome::Authenticated {
                        account_masked,
                        output,
                    }) => {
                        let newly_completed = if let Ok(mut guard) = hs_lock.lock() {
                            if let Some(ref mut st) = *guard {
                                if st.completed {
                                    false
                                } else {
                                    st.completed = true;
                                    true
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if !newly_completed {
                            session_key.zeroize();
                            let _ = write_http_response(
                                stream,
                                "410 Gone",
                                "application/json; charset=utf-8",
                                br#"{"ok":false,"error":"session already completed"}"#,
                            );
                            return None;
                        }
                        on_event(LanUiEvent::Authenticated {
                            account_masked: account_masked.clone(),
                        });
                        finished_output = Some(output);
                        LanServerResponse::Authenticated { account_masked }
                    }
                    Ok(CredentialStepOutcome::NeedSecondaryOtp {
                        account_masked,
                        prompt,
                    }) => {
                        on_event(LanUiEvent::NeedSecondaryOtp {
                            account_masked: account_masked.clone(),
                        });
                        LanServerResponse::NeedSecondaryOtp {
                            account_masked,
                            prompt,
                        }
                    }
                    Ok(CredentialStepOutcome::RetryError { message }) => {
                        LanServerResponse::RetryError { message }
                    }
                    Err(msg) => LanServerResponse::RetryError { message: msg },
                }
            }
        };

        let enc_resp = encrypt_v2_json(&session_key, &server_reply);
        session_key.zeroize();

        if let Ok(resp_frame) = enc_resp {
            let body = serde_json::to_vec(&resp_frame).unwrap_or_default();
            let _ = write_http_response(stream, "200 OK", "application/json; charset=utf-8", &body);
            let _ = stream.flush();
        } else {
            let _ = write_http_response(
                stream,
                "500 Internal Server Error",
                "application/json; charset=utf-8",
                br#"{"ok":false,"error":"encryption error"}"#,
            );
        }
        return finished_output;
    }

    let _ = write_http_response(
        stream,
        "403 Forbidden",
        "text/plain; charset=utf-8",
        b"Sharlayan: invalid or expired one-time pairing token.",
    );
    None
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    body_bytes: Vec<u8>,
}

fn read_http_request(
    stream: &mut TcpStream,
    authority: Option<&AllowedHttpAuthority>,
) -> Option<ParsedHttpRequest> {
    let req_deadline = Instant::now() + HTTP_REQUEST_DEADLINE;
    let mut buf = [0u8; 16384];
    let mut total = 0usize;
    let header_end = loop {
        if total >= buf.len() {
            let _ = write_http_response(
                stream,
                "413 Payload Too Large",
                "text/plain; charset=utf-8",
                b"Payload Too Large",
            );
            return None;
        }
        let now = Instant::now();
        if now >= req_deadline {
            let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
            let _ = write_http_response(
                stream,
                "408 Request Timeout",
                "text/plain; charset=utf-8",
                b"Request Timeout",
            );
            return None;
        }
        let _ = stream.set_read_timeout(Some((req_deadline - now).max(Duration::from_millis(1))));

        match stream.read(&mut buf[total..]) {
            Ok(0) => return None,
            Ok(n) => {
                total += n;
                if let Some(pos) = find_subslice(&buf[..total], b"\r\n\r\n") {
                    break pos + 4;
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(ref e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                let _ = write_http_response(
                    stream,
                    "408 Request Timeout",
                    "text/plain; charset=utf-8",
                    b"Request Timeout",
                );
                return None;
            }
            Err(_) => return None,
        }
    };

    let (method, path, content_len, host_hdr, origin_hdr, sec_fetch_site, content_type) = {
        let header_str = std::str::from_utf8(&buf[..header_end]).ok()?;
        let mut lines = header_str.lines();
        let req_line = lines.next()?;
        let mut parts = req_line.split_whitespace();
        let method = parts.next()?.to_owned();
        let raw_target = parts.next()?;
        let path = raw_target.split('?').next().unwrap_or(raw_target).to_owned();

        let mut content_len = 0usize;
        let mut host_hdr: Option<String> = None;
        let mut origin_hdr: Option<String> = None;
        let mut sec_fetch_site: Option<String> = None;
        let mut content_type: Option<String> = None;

        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim();
                let val = v.trim();
                if key.eq_ignore_ascii_case("content-length") {
                    content_len = match val.parse::<usize>() {
                        Ok(n) => n,
                        Err(_) => {
                            let _ = write_http_response(
                                stream,
                                "400 Bad Request",
                                "text/plain; charset=utf-8",
                                b"Invalid Content-Length",
                            );
                            return None;
                        }
                    };
                } else if key.eq_ignore_ascii_case("host") {
                    host_hdr = Some(val.to_owned());
                } else if key.eq_ignore_ascii_case("origin") {
                    origin_hdr = Some(val.to_owned());
                } else if key.eq_ignore_ascii_case("sec-fetch-site") {
                    sec_fetch_site = Some(val.to_owned());
                } else if key.eq_ignore_ascii_case("content-type") {
                    content_type = Some(val.to_owned());
                }
            }
        }
        (
            method,
            path,
            content_len,
            host_hdr,
            origin_hdr,
            sec_fetch_site,
            content_type,
        )
    };

    if let Some(auth_chk) = authority {
        let Some(ref h) = host_hdr else {
            let _ = write_http_response(
                stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"Missing Host header",
            );
            return None;
        };
        if !auth_chk.is_allowed_host(h) {
            let _ = write_http_response(
                stream,
                "403 Forbidden",
                "text/plain; charset=utf-8",
                b"Rejected unexpected Host header",
            );
            return None;
        }
        if method == "POST" {
            if let Some(ref sfs) = sec_fetch_site {
                if sfs.eq_ignore_ascii_case("cross-site") {
                    let _ = write_http_response(
                        stream,
                        "403 Forbidden",
                        "text/plain; charset=utf-8",
                        b"Cross-site request rejected",
                    );
                    return None;
                }
            }
            if let Some(ref orig) = origin_hdr {
                if !auth_chk.is_allowed_origin(orig) {
                    let _ = write_http_response(
                        stream,
                        "403 Forbidden",
                        "text/plain; charset=utf-8",
                        b"Cross-origin request rejected",
                    );
                    return None;
                }
            }
            let ct_ok = content_type
                .as_deref()
                .and_then(|ct| ct.split(';').next())
                .map(|m| m.trim().eq_ignore_ascii_case("application/json"))
                .unwrap_or(false);
            if !ct_ok {
                let _ = write_http_response(
                    stream,
                    "415 Unsupported Media Type",
                    "text/plain; charset=utf-8",
                    b"Content-Type must be application/json",
                );
                return None;
            }
        }
    }

    if content_len > 8192 {
        let _ = write_http_response(
            stream,
            "413 Payload Too Large",
            "text/plain; charset=utf-8",
            b"Body Too Large",
        );
        return None;
    }

    // Copy any body prefix already read after `\r\n\r\n`, then stream remaining bytes into a
    // dedicated `Vec<u8>` so `header_end + content_len > 16384` can never slice past `buf`!
    let mut body_bytes = Vec::with_capacity(content_len);
    let already_in_buf = total.saturating_sub(header_end).min(content_len);
    if already_in_buf > 0 {
        body_bytes.extend_from_slice(&buf[header_end..header_end + already_in_buf]);
    }
    let mut chunk = [0u8; 4096];
    while body_bytes.len() < content_len {
        let now = Instant::now();
        if now >= req_deadline {
            let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
            let _ = write_http_response(
                stream,
                "408 Request Timeout",
                "text/plain; charset=utf-8",
                b"Timeout reading body",
            );
            return None;
        }
        let _ = stream.set_read_timeout(Some((req_deadline - now).max(Duration::from_millis(1))));

        let rem = (content_len - body_bytes.len()).min(chunk.len());
        match stream.read(&mut chunk[..rem]) {
            Ok(0) => {
                let _ = write_http_response(
                    stream,
                    "400 Bad Request",
                    "text/plain; charset=utf-8",
                    b"Truncated HTTP request body",
                );
                return None;
            }
            Ok(n) => body_bytes.extend_from_slice(&chunk[..n]),
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                let _ = write_http_response(
                    stream,
                    "408 Request Timeout",
                    "text/plain; charset=utf-8",
                    b"Timeout reading body",
                );
                return None;
            }
        }
    }
    Some(ParsedHttpRequest {
        method,
        path,
        body_bytes,
    })
}

// ============================================================================
// Legacy v1 Single-Shot API (retained for compatibility & unit tests)
// ============================================================================

/// Login method selected by the user on the mobile companion webpage (v1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionAuthMode {
    DaoyuOtp,
    Password,
    DaoyuPush,
}

/// Decrypted credentials submitted from the phone browser (zeroed on drop, redacted Debug).
#[derive(Clone, Deserialize, Serialize, Zeroize, ZeroizeOnDrop)]
pub struct CompanionSubmission {
    #[zeroize(skip)]
    pub mode: CompanionAuthMode,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub secret: String,
    #[serde(default)]
    pub otp: String,
}

impl fmt::Debug for CompanionSubmission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompanionSubmission")
            .field("mode", &self.mode)
            .field("account_len", &self.account.len())
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct EncryptedEnvelope {
    #[serde(rename = "clientPublicKey")]
    pub client_public_key_b64: String,
    #[serde(rename = "nonce")]
    pub nonce_b64: String,
    #[serde(rename = "ciphertext")]
    pub ciphertext_b64: String,
}

/// Encrypts a v1 `CompanionSubmission` payload using X25519 + HKDF-SHA256 + ChaCha20-Poly1305.
pub fn encrypt_submission_for_server(
    server_pub_bytes: &[u8; 32],
    pair_token: &str,
    submission: &CompanionSubmission,
) -> Result<EncryptedEnvelope, String> {
    let mut csprng = rand::thread_rng();
    let client_secret = StaticSecret::random_from_rng(&mut csprng);
    let client_public = PublicKey::from(&client_secret);
    let server_public = PublicKey::from(*server_pub_bytes);

    let shared = client_secret.diffie_hellman(&server_public);
    if shared.as_bytes().iter().all(|&b| b == 0) {
        return Err("rejected low-order X25519 public key".to_string());
    }
    let hk = Hkdf::<Sha256>::new(Some(pair_token.as_bytes()), shared.as_bytes());
    let mut key = [0u8; 32];
    hk.expand(HKDF_INFO_V1, &mut key)
        .map_err(|_| "HKDF expand failed".to_string())?;

    let mut nonce_bytes = [0u8; 12];
    csprng.fill_bytes(&mut nonce_bytes);

    let cipher = ChaCha20Poly1305::new((&key).into());
    key.zeroize();

    let mut plaintext =
        serde_json::to_vec(submission).map_err(|e| format!("serialize submission: {e}"))?;
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext.as_ref())
        .map_err(|_| "AEAD encryption failed".to_string())?;
    plaintext.zeroize();

    Ok(EncryptedEnvelope {
        client_public_key_b64: B64.encode(client_public.as_bytes()),
        nonce_b64: B64.encode(nonce_bytes),
        ciphertext_b64: B64.encode(ciphertext),
    })
}

fn decrypt_envelope(
    server_secret: &StaticSecret,
    pair_token: &str,
    env: &EncryptedEnvelope,
) -> Result<CompanionSubmission, String> {
    let client_pk_vec = decode_b64_flexible(&env.client_public_key_b64)?;
    let client_pk_arr: [u8; 32] = client_pk_vec
        .try_into()
        .map_err(|_| "clientPublicKey must be 32 bytes".to_string())?;

    let nonce_vec = decode_b64_flexible(&env.nonce_b64)?;
    let nonce_arr: [u8; 12] = nonce_vec
        .try_into()
        .map_err(|_| "nonce must be 12 bytes".to_string())?;

    let ciphertext = decode_b64_flexible(&env.ciphertext_b64)?;

    let shared = server_secret.diffie_hellman(&PublicKey::from(client_pk_arr));
    if shared.as_bytes().iter().all(|&b| b == 0) {
        return Err("rejected low-order X25519 public key".to_string());
    }
    let hk = Hkdf::<Sha256>::new(Some(pair_token.as_bytes()), shared.as_bytes());
    let mut key = [0u8; 32];
    hk.expand(HKDF_INFO_V1, &mut key)
        .map_err(|_| "HKDF expand failed".to_string())?;

    let cipher = ChaCha20Poly1305::new((&key).into());
    key.zeroize();

    let mut plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce_arr), ciphertext.as_ref())
        .map_err(|_| "AEAD decryption failed (invalid authentication tag)".to_string())?;

    let parsed = serde_json::from_slice::<CompanionSubmission>(&plaintext)
        .map_err(|_| "decrypted payload JSON invalid".to_string());
    plaintext.zeroize();
    parsed
}

/// Detects the primary outbound LAN IPv4 address without transmitting any network packets.
pub fn detect_lan_ipv4() -> Option<Ipv4Addr> {
    for target in ["192.168.1.1:80", "10.0.0.1:80", "223.5.5.5:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(SocketAddr::V4(local)) = sock.local_addr() {
                    let ip = *local.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        return Some(ip);
                    }
                }
            }
        }
    }
    None
}

pub enum LanSessionResult {
    Submitted(CompanionSubmission),
    Cancelled,
    TimedOut,
}

/// Ephemeral one-shot LAN HTTP companion server (v1).
pub struct EphemeralLanAuthSession {
    ticket: LanPairingTicket,
    cancel_flag: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<Result<LanSessionResult, String>>>,
}

impl EphemeralLanAuthSession {
    pub fn start(
        bind_ip: IpAddr,
        display_lan_ip: &str,
        ttl: Duration,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(SocketAddr::new(bind_ip, 0))
            .map_err(|e| format!("failed to bind ephemeral LAN port: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("failed setting nonblocking listener: {e}"))?;
        let listen_port = listener
            .local_addr()
            .map_err(|e| format!("failed reading bound port: {e}"))?
            .port();

        let mut rng = rand::thread_rng();
        let mut token_bytes = [0u8; 16];
        rng.fill_bytes(&mut token_bytes);
        let pair_token: String = token_bytes.iter().map(|b| format!("{b:02x}")).collect();
        let pin_num = rng.next_u32() % 10_000;
        let verification_pin = format!("{pin_num:04}");

        let server_secret = StaticSecret::random_from_rng(&mut rng);
        let server_public = PublicKey::from(&server_secret);
        let server_pub_b64 = B64.encode(server_public.as_bytes());
        let server_pub_b64url = B64URL_NOPAD.encode(server_public.as_bytes());

        let pairing_url = LanPairingTicket::format_qr_url(display_lan_ip, listen_port, &pair_token);
        let ticket = LanPairingTicket {
            listen_port,
            pairing_url,
            pair_token: pair_token.clone(),
            server_public_key_b64url: server_pub_b64url,
            bundle_hash_b64url: String::new(),
            verification_pin: verification_pin.clone(),
            ttl,
        };

        let authority = AllowedHttpAuthority::new(bind_ip, display_lan_ip, listen_port);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_clone = Arc::clone(&cancel_flag);

        let worker = thread::spawn(move || {
            run_ephemeral_http_loop(
                listener,
                authority,
                pair_token,
                verification_pin,
                server_secret,
                server_pub_b64,
                ttl,
                cancel_clone,
            )
        });

        Ok(Self {
            ticket,
            cancel_flag,
            worker: Some(worker),
        })
    }

    pub fn ticket(&self) -> &LanPairingTicket {
        &self.ticket
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel_flag)
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    pub fn wait(mut self) -> Result<LanSessionResult, String> {
        if let Some(handle) = self.worker.take() {
            handle
                .join()
                .map_err(|_| "LAN companion worker thread panicked".to_string())?
        } else {
            Ok(LanSessionResult::Cancelled)
        }
    }
}

impl Drop for EphemeralLanAuthSession {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_ephemeral_http_loop(
    listener: TcpListener,
    authority: AllowedHttpAuthority,
    pair_token: String,
    verification_pin: String,
    server_secret: StaticSecret,
    server_pub_b64: String,
    ttl: Duration,
    cancel_flag: Arc<AtomicBool>,
) -> Result<LanSessionResult, String> {
    let deadline = Instant::now() + ttl;
    let shared_authority = Arc::new(authority);
    let get_route = Arc::new(format!("/pair/{pair_token}"));
    let post_route = Arc::new(format!("/pair/{pair_token}/submit"));
    let shared_token = Arc::new(pair_token);
    let shared_pin = Arc::new(verification_pin);
    let shared_secret = Arc::new(server_secret);
    let shared_pub_b64 = Arc::new(server_pub_b64);
    let active_conns = Arc::new(AtomicUsize::new(0));

    let (tx, rx) = mpsc::channel::<CompanionSubmission>();

    let outcome = loop {
        if let Ok(submission) = rx.try_recv() {
            break Ok(LanSessionResult::Submitted(submission));
        }
        if cancel_flag.load(Ordering::SeqCst) {
            break Ok(LanSessionResult::Cancelled);
        }
        if Instant::now() >= deadline {
            break Ok(LanSessionResult::TimedOut);
        }

        match listener.accept() {
            Ok((mut stream, _peer)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                if active_conns.load(Ordering::Acquire) >= MAX_CONCURRENT_LAN_CONNS {
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
                    let _ = write_http_response(
                        &mut stream,
                        "503 Service Unavailable",
                        "text/plain; charset=utf-8",
                        b"Too Many Concurrent Connections",
                    );
                    continue;
                }
                let _ = stream.set_read_timeout(Some(HTTP_REQUEST_DEADLINE));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                active_conns.fetch_add(1, Ordering::AcqRel);
                let conn_guard = ActiveConnGuard(Arc::clone(&active_conns));

                let remaining = deadline
                    .saturating_duration_since(Instant::now())
                    .as_secs();
                let auth_chk = Arc::clone(&shared_authority);
                let get_r = Arc::clone(&get_route);
                let post_r = Arc::clone(&post_route);
                let tok = Arc::clone(&shared_token);
                let pin = Arc::clone(&shared_pin);
                let sec = Arc::clone(&shared_secret);
                let pub_b64 = Arc::clone(&shared_pub_b64);
                let tx_conn = tx.clone();

                thread::spawn(move || {
                    let _guard = conn_guard;
                    if let Some(submission) = handle_single_http_conn(
                        &mut stream,
                        &auth_chk,
                        &get_r,
                        &post_r,
                        &tok,
                        &pin,
                        &sec,
                        &pub_b64,
                        remaining,
                    ) {
                        let _ = tx_conn.send(submission);
                    }
                });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                break Err(format!("LAN listener accept error: {e}"));
            }
        }
    };

    drop(listener);
    outcome
}

#[allow(clippy::too_many_arguments)]
fn handle_single_http_conn(
    stream: &mut TcpStream,
    authority: &AllowedHttpAuthority,
    get_route: &str,
    post_route: &str,
    pair_token: &str,
    verification_pin: &str,
    server_secret: &StaticSecret,
    server_pub_b64: &str,
    remaining_secs: u64,
) -> Option<CompanionSubmission> {
    let req = read_http_request(stream, Some(authority))?;
    let method = req.method;
    let path = req.path;
    let body_bytes = req.body_bytes;

    if method == "GET" && path == get_route {
        let html = format!(
            "<!DOCTYPE html><html><body><script>const SERVER_PUB_B64 = \"{server_pub_b64}\"; const PIN = \"{verification_pin}\"; const TTL = {remaining_secs};</script></body></html>"
        );
        let _ = write_http_response(stream, "200 OK", "text/html; charset=utf-8", html.as_bytes());
        return None;
    }

    if method == "POST" && path == post_route {
        let Ok(env) = serde_json::from_slice::<EncryptedEnvelope>(&body_bytes) else {
            let _ = write_http_response(
                stream,
                "400 Bad Request",
                "application/json",
                br#"{"ok":false,"error":"invalid encrypted envelope"}"#,
            );
            return None;
        };

        match decrypt_envelope(server_secret, pair_token, &env) {
            Ok(submission) => {
                let _ = write_http_response(
                    stream,
                    "200 OK",
                    "application/json; charset=utf-8",
                    br#"{"ok":true}"#,
                );
                let _ = stream.flush();
                return Some(submission);
            }
            Err(_) => {
                let _ = write_http_response(
                    stream,
                    "400 Bad Request",
                    "application/json; charset=utf-8",
                    br#"{"ok":false,"error":"decryption failed"}"#,
                );
                return None;
            }
        }
    }

    let _ = write_http_response(
        stream,
        "403 Forbidden",
        "text/plain; charset=utf-8",
        b"Sharlayan: invalid or expired one-time pairing token.",
    );
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store, no-cache\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn render_v2_fallback_html(pair_token: &str, server_pub_b64url: &str, remaining_secs: u64) -> String {
    MOBILE_V2_FALLBACK_HTML
        .replace("__SHARLAYAN_TOKEN__", pair_token)
        .replace("__SHARLAYAN_PUBKEY__", server_pub_b64url)
        .replace("__SHARLAYAN_TTL__", &remaining_secs.to_string())
}

const MOBILE_V2_FALLBACK_HTML: &str = r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1">
<title>Sharlayan 萨雷安 · 掌机扫码登录</title>
<style>
  :root { color-scheme: dark; --bg: #0f141d; --card: #182130; --accent: #56b4e9; --ok: #4ec9b0; --text: #f0f4f8; --muted: #94a3b8; }
  * { box-sizing: border-box; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; }
  body { margin: 0; padding: 18px; background: var(--bg); color: var(--text); display: flex; justify-content: center; }
  .wrap { width: 100%; max-width: 420px; background: var(--card); border-radius: 18px; padding: 22px; box-shadow: 0 12px 32px rgba(0,0,0,.45); border: 1px solid rgba(255,255,255,.08); }
  .step { display: none; }
  .step.active { display: block; }
  .sas-box { text-align: center; background: rgba(86,180,233,.12); border: 1px solid rgba(86,180,233,.35); border-radius: 14px; padding: 20px 14px; margin: 16px 0; }
  .sas-code { font-size: 38px; font-weight: 800; letter-spacing: 8px; color: var(--accent); }
  label { display: block; font-size: 13px; color: var(--muted); margin: 12px 0 6px; }
  input { width: 100%; padding: 13px 14px; font-size: 16px; border-radius: 10px; border: 1px solid rgba(255,255,255,.16); background: #0b1018; color: var(--text); outline: none; }
  input:focus { border-color: var(--accent); }
  button { margin-top: 16px; width: 100%; padding: 14px; font-size: 16px; font-weight: 700; border-radius: 12px; border: none; background: var(--accent); color: #081018; cursor: pointer; }
  button.secondary { background: rgba(255,255,255,.08); color: var(--text); margin-top: 10px; }
  button:disabled { opacity: .5; }
  .err { color: #f87171; font-size: 13px; margin-top: 10px; display: none; }
  .meta { display: flex; justify-content: space-between; font-size: 12px; color: var(--muted); margin-bottom: 12px; }
</style>
</head>
<body>
<div class="wrap">
  <div class="meta">
    <span>Sharlayan 双向公钥加密连接</span>
    <span>剩余 <span id="ttl">__SHARLAYAN_TTL__</span>s</span>
  </div>

  <div id="stepSas" class="step active">
    <h2 style="margin:0 0 6px;font-size:19px;">1. 核对设备安全确认码</h2>
    <div style="font-size:13px;color:var(--muted);">请确认掌机屏幕上显示的 4 位数字与下方完全一致：</div>
    <div class="sas-box"><div class="sas-code" id="sasDisplay">····</div></div>
    <button id="btnConfirmSas" disabled>一致，继续登录</button>
  </div>

  <div id="stepAccount" class="step">
    <h2 style="margin:0 0 6px;font-size:19px;">2. 输入盛趣通行证</h2>
    <form id="accountForm" autocomplete="on">
      <label for="accountInput">手机号 / 邮箱 / 通行证账号</label>
      <input id="accountInput" name="username" type="text" autocomplete="username" autocapitalize="none" spellcheck="false" placeholder="输入后将优先尝试叨鱼一键登录">
      <button id="btnAccount" type="submit">下一步</button>
    </form>
  </div>

  <div id="stepPush" class="step">
    <h2 style="margin:0 0 6px;font-size:19px;">3. 请在叨鱼 App 确认登录</h2>
    <div style="font-size:13px;color:var(--muted);" id="pushDesc">已向您的叨鱼 App 发送一键登录请求</div>
    <div class="sas-box" id="serialBox" style="display:none;">
      <div style="font-size:12px;color:var(--muted);margin-bottom:4px;">叨鱼推送确认码</div>
      <div class="sas-code" id="serialDisplay">--</div>
    </div>
    <button class="secondary" id="btnSwitchPwd" type="button">改用密码或动态密码登录</button>
  </div>

  <div id="stepSecret" class="step">
    <h2 style="margin:0 0 6px;font-size:19px;" id="secretTitle">4. 输入动态密码或静态密码</h2>
    <div style="font-size:13px;color:var(--muted);margin-bottom:8px;" id="secretHint">自动识别 6 位字母/数字叨鱼动态密码与静态密码</div>
    <form id="secretForm" autocomplete="on">
      <input id="hiddenUser" name="username" type="text" autocomplete="username" style="display:none;">
      <label for="secretInput" id="secretLabel">密码 / 叨鱼 6 位动态密码</label>
      <input id="secretInput" name="password" type="password" autocomplete="current-password" placeholder="输入 6 位叨鱼动态码或填充静态密码">
      <div style="font-size:12px;color:var(--accent);margin-top:8px;" id="channelBadge">待输入</div>
      <button id="btnSecret" type="submit">完成掌机登录</button>
    </form>
  </div>

  <div id="stepBlocked" class="step">
    <h2 style="color:var(--err);margin:0 0 10px;font-size:19px;">无法登录</h2>
    <p style="font-size:14px;line-height:1.6;margin:0 0 10px;">服务器要求你进行额外验证。这导致 Sharlayan 无法直接登录到你的通行证。</p>
    <p style="font-size:14px;line-height:1.6;margin:0 0 10px;">这可能是因为你在异地登录、行为异常所导致的风控。在特殊时期，从海外登录的玩家可能也会受到影响。</p>
    <p style="font-size:13px;color:var(--muted);line-height:1.6;margin:0 0 14px;">你可以尝试在手机上绑定「叨鱼」app，以便使用其他方式登录。</p>
    <button class="secondary" id="btnBackFromBlocked" type="button">返回改用叨鱼动态密码</button>
  </div>

  <div id="stepDone" class="step" style="text-align:center;padding:20px 6px;">
    <h2 style="color:var(--ok);margin:0 0 8px;">✓ 掌机已完成登录</h2>
    <p style="font-size:14px;color:var(--muted);">临时局域网端口已自动销毁，现在可关闭此页面并回到掌机游玩。</p>
  </div>

  <div id="errBox" class="err"></div>
</div>
<script>
(() => {
  const PAIR_TOKEN = "__SHARLAYAN_TOKEN__";
  const FALLBACK_SPK = "__SHARLAYAN_PUBKEY__";
  let ttl = parseInt("__SHARLAYAN_TTL__", 10) || 180;
  let sessionKey = null;
  let pushTimer = null;

  const ttlEl = document.getElementById("ttl");
  setInterval(() => { ttl = Math.max(0, ttl - 1); ttlEl.textContent = String(ttl); }, 1000);

  const showStep = id => {
    document.querySelectorAll(".step").forEach(s => s.classList.remove("active"));
    document.getElementById(id).classList.add("active");
    document.getElementById("errBox").style.display = "none";
  };
  const showErr = msg => {
    const b = document.getElementById("errBox");
    b.textContent = msg;
    b.style.display = "block";
  };

  const b64UrlToBytes = s => {
    const pad = "=".repeat((4 - (s.length % 4)) % 4);
    const std = (s + pad).replace(/-/g, "+").replace(/_/g, "/");
    return Uint8Array.from(atob(std), c => c.charCodeAt(0));
  };
  const bytesToB64Url = b => {
    let s = ""; for (let i = 0; i < b.length; i++) s += String.fromCharCode(b[i]);
    return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  };

  const P25519 = (1n << 255n) - 19n;
  const modP = x => { const r = x % P25519; return r < 0n ? r + P25519 : r; };
  const powModP = (b, e) => { let res = 1n, base = modP(b), exp = e; while (exp > 0n) { if (exp & 1n) res = modP(res * base); base = modP(base * base); exp >>= 1n; } return res; };
  const bytesToBigLE = b => { let r = 0n; for (let i = b.length - 1; i >= 0; i--) r = (r << 8n) | BigInt(b[i]); return r; };
  const bigToBytesLE = (n, len) => { const o = new Uint8Array(len); let v = n; for (let i = 0; i < len; i++) { o[i] = Number(v & 0xffn); v >>= 8n; } return o; };
  function x25519(scalarBytes, uBytes) {
    const kArr = new Uint8Array(scalarBytes); kArr[0] &= 248; kArr[31] &= 127; kArr[31] |= 64;
    const k = bytesToBigLE(kArr);
    const uClean = new Uint8Array(uBytes); uClean[31] &= 127;
    const x1 = modP(bytesToBigLE(uClean));
    let x2 = 1n, z2 = 0n, x3 = x1, z3 = 1n, swap = 0n;
    for (let t = 254n; t >= 0n; t--) {
      const kt = (k >> t) & 1n; swap ^= kt;
      if (swap) { [x2, x3] = [x3, x2]; [z2, z3] = [z3, z2]; }
      swap = kt;
      const A = modP(x2 + z2), AA = modP(A * A), B = modP(x2 - z2), BB = modP(B * B), E = modP(AA - BB);
      const C = modP(x3 + z3), D = modP(x3 - z3), DA = modP(D * A), CB = modP(C * B);
      x3 = modP((DA + CB) * (DA + CB)); z3 = modP(x1 * modP((DA - CB) * (DA - CB)));
      x2 = modP(AA * BB); z2 = modP(E * modP(AA + 121665n * E));
    }
    if (swap) { [x2, x3] = [x3, x2]; [z2, z3] = [z3, z2]; }
    return bigToBytesLE(modP(x2 * powModP(z2, P25519 - 2n)), 32);
  }

  const K256 = new Uint32Array([
    0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
    0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
    0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
    0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
    0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
    0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
    0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
    0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2
  ]);
  const rotr = (x, n) => (x >>> n) | (x << (32 - n));
  function sha256(msg) {
    const l = msg.length, padLen = ((l + 9 + 63) & ~63), b = new Uint8Array(padLen);
    b.set(msg); b[l] = 0x80;
    const dv = new DataView(b.buffer);
    dv.setUint32(padLen - 8, Math.floor((l * 8) / 0x100000000), false);
    dv.setUint32(padLen - 4, (l * 8) >>> 0, false);
    let h0=0x6a09e667,h1=0xbb67ae85,h2=0x3c6ef372,h3=0xa54ff53a,h4=0x510e527f,h5=0x9b05688c,h6=0x1f83d9ab,h7=0x5be0cd19;
    const w = new Uint32Array(64);
    for (let i = 0; i < padLen; i += 64) {
      for (let j = 0; j < 16; j++) w[j] = dv.getUint32(i + j * 4, false);
      for (let j = 16; j < 64; j++) {
        const s0 = rotr(w[j-15],7)^rotr(w[j-15],18)^(w[j-15]>>>3), s1 = rotr(w[j-2],17)^rotr(w[j-2],19)^(w[j-2]>>>10);
        w[j] = (w[j-16]+s0+w[j-7]+s1)>>>0;
      }
      let a=h0,b0=h1,c=h2,d=h3,e=h4,f=h5,g=h6,h=h7;
      for (let j = 0; j < 64; j++) {
        const S1 = rotr(e,6)^rotr(e,11)^rotr(e,25), ch = (e&f)^(~e&g), t1 = (h+S1+ch+K256[j]+w[j])>>>0;
        const S0 = rotr(a,2)^rotr(a,13)^rotr(a,22), maj = (a&b0)^(a&c)^(b0&c), t2 = (S0+maj)>>>0;
        h=g; g=f; f=e; e=(d+t1)>>>0; d=c; c=b0; b0=a; a=(t1+t2)>>>0;
      }
      h0=(h0+a)>>>0; h1=(h1+b0)>>>0; h2=(h2+c)>>>0; h3=(h3+d)>>>0; h4=(h4+e)>>>0; h5=(h5+f)>>>0; h6=(h6+g)>>>0; h7=(h7+h)>>>0;
    }
    const out = new Uint8Array(32), odv = new DataView(out.buffer);
    [h0,h1,h2,h3,h4,h5,h6,h7].forEach((v, idx) => odv.setUint32(idx * 4, v, false));
    return out;
  }
  function hmacSha256(key, data) {
    const k = key.length > 64 ? sha256(key) : key, kp = new Uint8Array(64); kp.set(k);
    const ipad = new Uint8Array(64 + data.length), opad = new Uint8Array(64 + 32);
    for (let i = 0; i < 64; i++) { ipad[i] = kp[i] ^ 0x36; opad[i] = kp[i] ^ 0x5c; }
    ipad.set(data, 64); opad.set(sha256(ipad), 64);
    return sha256(opad);
  }
  function hkdfSha256(ikm, salt, info, len) {
    const prk = hmacSha256(salt, ikm), t = new Uint8Array(info.length + 1);
    t.set(info); t[info.length] = 1;
    return hmacSha256(prk, t).subarray(0, len);
  }
  const rotl = (v, c) => (v << c) | (v >>> (32 - c));
  function chacha20Block(key, counter, nonce) {
    const st = new Uint32Array(16);
    st[0]=0x61707865; st[1]=0x3320646e; st[2]=0x79622d32; st[3]=0x6b206574;
    const kdv = new DataView(key.buffer, key.byteOffset, 32), ndv = new DataView(nonce.buffer, nonce.byteOffset, 12);
    for (let i = 0; i < 8; i++) st[4 + i] = kdv.getUint32(i * 4, true);
    st[12] = counter >>> 0;
    for (let i = 0; i < 3; i++) st[13 + i] = ndv.getUint32(i * 4, true);
    const w = new Uint32Array(st);
    const qr = (a,b,c,d) => {
      w[a]=(w[a]+w[b])>>>0; w[d]=rotl(w[d]^w[a],16); w[c]=(w[c]+w[d])>>>0; w[b]=rotl(w[b]^w[c],12);
      w[a]=(w[a]+w[b])>>>0; w[d]=rotl(w[d]^w[a],8); w[c]=(w[c]+w[d])>>>0; w[b]=rotl(w[b]^w[c],7);
    };
    for (let i = 0; i < 10; i++) { qr(0,4,8,12); qr(1,5,9,13); qr(2,6,10,14); qr(3,7,11,15); qr(0,5,10,15); qr(1,6,11,12); qr(2,7,8,13); qr(3,4,9,14); }
    const out = new Uint8Array(64), odv = new DataView(out.buffer);
    for (let i = 0; i < 16; i++) odv.setUint32(i * 4, (w[i] + st[i]) >>> 0, true);
    return out;
  }
  function poly1305Tag(otk, ct) {
    const rB = new Uint8Array(otk.subarray(0, 16));
    rB[3]&=15; rB[7]&=15; rB[11]&=15; rB[15]&=15; rB[4]&=252; rB[8]&=252; rB[12]&=252;
    const r = bytesToBigLE(rB), s = bytesToBigLE(otk.subarray(16, 32)), P1305 = (1n << 130n) - 5n;
    const pad = (16 - (ct.length % 16)) % 16, mac = new Uint8Array(ct.length + pad + 16);
    mac.set(ct, 0);
    new DataView(mac.buffer).setUint32(mac.length - 8, ct.length >>> 0, true);
    let acc = 0n;
    for (let i = 0; i < mac.length; i += 16) {
      const c = mac.subarray(i, i + 16);
      acc = ((acc + (bytesToBigLE(c) | (1n << BigInt(c.length * 8)))) * r) % P1305;
    }
    return bigToBytesLE((acc + s) & ((1n << 128n) - 1n), 16);
  }
  function aeadSeal(key, obj, nonceOpt) {
    const nonce = nonceOpt || (() => { const n = new Uint8Array(12); window.crypto.getRandomValues(n); return n; })();
    if (nonce.length !== 12) throw new Error("Nonce 长度异常");
    const pt = new TextEncoder().encode(JSON.stringify(obj));
    const otk = chacha20Block(key, 0, nonce).subarray(0, 32);
    const ct = new Uint8Array(pt.length);
    for (let off = 0, ctr = 1; off < pt.length; off += 64, ctr++) {
      const ks = chacha20Block(key, ctr, nonce);
      for (let i = 0; i < Math.min(64, pt.length - off); i++) ct[off + i] = pt[off + i] ^ ks[i];
    }
    pt.fill(0);
    const tag = poly1305Tag(otk, ct), full = new Uint8Array(ct.length + 16);
    full.set(ct, 0); full.set(tag, ct.length);
    return { nonce: bytesToB64Url(nonce), ciphertext: bytesToB64Url(full) };
  }
  function aeadOpen(key, frame) {
    const nonce = b64UrlToBytes(frame.nonce), full = b64UrlToBytes(frame.ciphertext);
    if (nonce.length !== 12 || full.length < 16) throw new Error("密文长度异常");
    const ct = full.subarray(0, full.length - 16), tag = full.subarray(full.length - 16);
    const otk = chacha20Block(key, 0, nonce).subarray(0, 32), exp = poly1305Tag(otk, ct);
    let diff = 0; for (let i = 0; i < 16; i++) diff |= tag[i] ^ exp[i];
    if (diff !== 0) throw new Error("加密响应校验失败");
    const pt = new Uint8Array(ct.length);
    for (let off = 0, ctr = 1; off < ct.length; off += 64, ctr++) {
      const ks = chacha20Block(key, ctr, nonce);
      for (let i = 0; i < Math.min(64, ct.length - off); i++) pt[off + i] = ct[off + i] ^ ks[i];
    }
    const decoded = new TextDecoder().decode(pt);
    pt.fill(0);
    return JSON.parse(decoded);
  }

  async function sendAction(actionObj) {
    const resp = await fetch(`/pair/${PAIR_TOKEN}/api/action`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(aeadSeal(sessionKey, actionObj))
    });
    if (!resp.ok) throw new Error("安全会话已失效或超时");
    return aeadOpen(sessionKey, await resp.json());
  }

  (async () => {
    try {
      const hashParams = new URLSearchParams(location.hash.replace(/^#/, ""));
      const hashSpk = (hashParams.get("spk") || "").trim();
      const hashBh = (hashParams.get("bh") || "").trim();
      if (!hashSpk) throw new Error("缺少设备安全公钥参数（#spk），请重新扫描掌机完整二维码");
      const serverPub = b64UrlToBytes(hashSpk);
      if (serverPub.length !== 32) throw new Error("安全公钥长度异常，请重新扫描二维码");
      const sk = new Uint8Array(32); window.crypto.getRandomValues(sk);
      const base = new Uint8Array(32); base[0] = 9;
      const clientPub = x25519(sk, base);
      const shared = x25519(sk, serverPub);
      if (shared.every(b => b === 0)) {
        sk.fill(0);
        throw new Error("拒绝低阶 X25519 公钥");
      }
      const enc = new TextEncoder(), salt = enc.encode(PAIR_TOKEN);
      const pEnc = enc.encode("sharlayan-lan-v2-enc"), pSas = enc.encode("sharlayan-lan-v2-sas");
      const infoEnc = new Uint8Array(pEnc.length + 64); infoEnc.set(pEnc, 0); infoEnc.set(clientPub, pEnc.length); infoEnc.set(serverPub, pEnc.length + 32);
      const infoSas = new Uint8Array(pSas.length + 64); infoSas.set(pSas, 0); infoSas.set(clientPub, pSas.length); infoSas.set(serverPub, pSas.length + 32);
      sessionKey = hkdfSha256(shared, salt, infoEnc, 32);
      const sasBytes = hkdfSha256(shared, salt, infoSas, 4);
      sk.fill(0);
      shared.fill(0);
      const sasCode = String((new DataView(sasBytes.buffer, sasBytes.byteOffset, 4).getUint32(0, false)) % 10000).padStart(4, "0");

      const hsResp = await fetch(`/pair/${PAIR_TOKEN}/api/handshake`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ clientPublicKey: bytesToB64Url(clientPub) })
      });
      const hsJson = await hsResp.json();
      if (!hsResp.ok || hsJson.serverPublicKey !== hashSpk) throw new Error(hsJson.error || "公钥指纹不一致，连接已中止");
      if (hashBh && hsJson.bundleHash && hsJson.bundleHash !== hashBh) throw new Error("前端资源完整性指纹不一致，连接已中止");
      document.getElementById("sasDisplay").textContent = sasCode;
      document.getElementById("btnConfirmSas").disabled = false;
    } catch (e) { showErr(e.message || "握手失败"); }
  })();

  document.getElementById("btnConfirmSas").addEventListener("click", async () => {
    try {
      await sendAction({ type: "confirm_sas" });
      showStep("stepAccount");
    } catch (e) { showErr(e.message); }
  });

  function enterSecretStep(hint) {
    if (pushTimer) { clearInterval(pushTimer); pushTimer = null; }
    if (hint) document.getElementById("secretHint").textContent = hint;
    showStep("stepSecret");
  }

  document.getElementById("accountForm").addEventListener("submit", async e => {
    e.preventDefault();
    const account = document.getElementById("accountInput").value.trim();
    if (!account) { showErr("请输入登录账号"); return; }
    document.getElementById("hiddenUser").value = account;
    try {
      const r = await sendAction({ type: "submit_account", account });
      if (r.type === "push_sent") {
        if (r.serialNum) {
          document.getElementById("serialBox").style.display = "block";
          document.getElementById("serialDisplay").textContent = r.serialNum;
        }
        showStep("stepPush");
        pushTimer = setInterval(async () => {
          try {
            const p = await sendAction({ type: "poll_push" });
            if (p.type === "authenticated") { clearInterval(pushTimer); showStep("stepDone"); }
            else if (p.type === "fallback_password") { enterSecretStep(p.reason); }
          } catch (_) {}
        }, 2000);
      } else if (r.type === "fallback_password") {
        enterSecretStep(r.reason);
      } else if (r.type === "retry_error") { showErr(r.message); }
    } catch (err) { showErr(err.message); }
  });

  document.getElementById("btnSwitchPwd").addEventListener("click", async () => {
    try { const r = await sendAction({ type: "cancel_push" }); enterSecretStep(r.reason); }
    catch (err) { enterSecretStep("请输入动态密码或静态密码"); }
  });

  const secretInput = document.getElementById("secretInput");
  const badge = document.getElementById("channelBadge");
  secretInput.addEventListener("input", () => {
    const v = secretInput.value.trim();
    if (/^[A-Za-z0-9]{6}$/.test(v)) badge.textContent = "已识别为：叨鱼 6 位动态密码（自动转大写验证）";
    else if (v.length > 0) badge.textContent = "已识别为：静态密码渠道";
    else badge.textContent = "待输入";
  });

  document.getElementById("btnBackFromBlocked").addEventListener("click", () => {
    enterSecretStep("请输入 6 位叨鱼动态密码登录");
  });

  document.getElementById("secretForm").addEventListener("submit", async e => {
    e.preventDefault();
    const secret = secretInput.value;
    if (!secret.trim()) { showErr("请输入密码或动态密码"); return; }
    const channel = /^[A-Za-z0-9]{6}$/.test(secret.trim()) ? "daoyu_otp" : "password";
    try {
      const r = await sendAction({ type: "submit_credential", channel, secret });
      if (r.type === "authenticated") { secretInput.value = ""; showStep("stepDone"); }
      else if (r.type === "need_secondary_otp") {
        secretInput.value = "";
        showStep("stepBlocked");
      } else if (r.type === "retry_error") { showErr(r.message); }
    } catch (err) { showErr(err.message); }
  });
})();
</script>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_identical_v2_key_and_sas_and_detects_mitm_key_substitution() {
        let mut rng = rand::thread_rng();
        let client_sk = StaticSecret::random_from_rng(&mut rng);
        let client_pk = *PublicKey::from(&client_sk).as_bytes();
        let server_sk = StaticSecret::random_from_rng(&mut rng);
        let server_pk = *PublicKey::from(&server_sk).as_bytes();
        let mitm_sk = StaticSecret::random_from_rng(&mut rng);
        let mitm_pk = *PublicKey::from(&mitm_sk).as_bytes();
        let token = "0123456789abcdef0123456789abcdef";

        let (c_key, c_sas) =
            derive_v2_session_keys(&client_sk, &server_pk, token, &client_pk, &server_pk).unwrap();
        let (s_key, s_sas) =
            derive_v2_session_keys(&server_sk, &client_pk, token, &client_pk, &server_pk).unwrap();

        assert_eq!(c_key, s_key);
        assert_eq!(c_sas, s_sas);
        assert_eq!(c_sas.len(), 4);

        // Active MITM substituting server_pk produces a completely different key/SAS
        let (m_key, _) =
            derive_v2_session_keys(&client_sk, &mitm_pk, token, &client_pk, &mitm_pk).unwrap();
        assert_ne!(c_key, m_key);
    }

    struct MockFiveStepBackend;

    impl LanAuthBackend for MockFiveStepBackend {
        type Output = String;

        fn begin_account(&self, account: &str) -> Result<AccountStepOutcome, String> {
            if account == "push_user" {
                Ok(AccountStepOutcome::PushSent {
                    account_masked: "pu***er".into(),
                    serial_num: "88".into(),
                })
            } else {
                Ok(AccountStepOutcome::FallbackPassword {
                    account_masked: "fa***ck".into(),
                    reason: "未绑定叨鱼推送".into(),
                })
            }
        }

        fn poll_push(&self) -> Result<PushPollStepOutcome<Self::Output>, String> {
            Ok(PushPollStepOutcome::Pending)
        }

        fn cancel_push(&self) -> AccountStepOutcome {
            AccountStepOutcome::FallbackPassword {
                account_masked: "pu***er".into(),
                reason: "已手动切换".into(),
            }
        }

        fn submit_credential(
            &self,
            channel: CredentialChannel,
            secret: &str,
        ) -> Result<CredentialStepOutcome<Self::Output>, String> {
            match (channel, secret) {
                (CredentialChannel::DaoyuOtp, "BSTFMV") => {
                    Ok(CredentialStepOutcome::Authenticated {
                        account_masked: "fa***ck".into(),
                        output: "TICKET_OK_OTP".into(),
                    })
                }
                (CredentialChannel::Password, "need2fa_pass") => {
                    Ok(CredentialStepOutcome::NeedSecondaryOtp {
                        account_masked: "fa***ck".into(),
                        prompt: "服务器要求你进行额外验证。这导致 Sharlayan 无法直接登录到你的通行证。".into(),
                    })
                }
                _ => Ok(CredentialStepOutcome::RetryError {
                    message: "密码错误".into(),
                }),
            }
        }
    }

    #[test]
    fn executes_full_v2_five_step_session_with_single_client_lock_and_teardown() {
        let events: Arc<Mutex<Vec<LanUiEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let ev_clone = Arc::clone(&events);

        let session = EphemeralLanAuthV2Session::start(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            "127.0.0.1",
            Duration::from_secs(10),
            MockFiveStepBackend,
            None,
            move |ev| ev_clone.lock().unwrap().push(ev),
        )
        .unwrap();

        let port = session.ticket().listen_port;
        let token = session.ticket().pair_token.clone();
        let spk_b64 = session.ticket().server_public_key_b64url.clone();
        assert!(session.ticket().pairing_url.contains("#spk="));

        let server_pk: [u8; 32] = decode_b64_flexible(&spk_b64).unwrap().try_into().unwrap();
        let mut rng = rand::thread_rng();
        let client_sk = StaticSecret::random_from_rng(&mut rng);
        let client_pk = *PublicKey::from(&client_sk).as_bytes();
        let (k_enc, client_sas) =
            derive_v2_session_keys(&client_sk, &server_pk, &token, &client_pk, &server_pk).unwrap();

        let http_post = |route: &str, body: &[u8]| -> (String, Vec<u8>) {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let req = format!(
                "POST {route} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            s.write_all(req.as_bytes()).unwrap();
            s.write_all(body).unwrap();
            let mut raw = Vec::new();
            s.read_to_end(&mut raw).unwrap();
            let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
            let hdr = String::from_utf8_lossy(&raw[..split]).into_owned();
            (hdr, raw[split + 4..].to_vec())
        };

        // 1. Handshake locks session and emits identical SAS on handheld
        let hs_body = serde_json::to_vec(&serde_json::json!({
            "clientPublicKey": B64URL_NOPAD.encode(client_pk)
        }))
        .unwrap();
        let (hdr, _) = http_post(&format!("/pair/{token}/api/handshake"), &hs_body);
        assert!(hdr.starts_with("HTTP/1.1 200 OK"));

        // Competing attacker handshake must get 409 Conflict
        let rogue_sk = StaticSecret::random_from_rng(&mut rng);
        let rogue_pk = *PublicKey::from(&rogue_sk).as_bytes();
        let rogue_body = serde_json::to_vec(&serde_json::json!({
            "clientPublicKey": B64URL_NOPAD.encode(rogue_pk)
        }))
        .unwrap();
        let (rogue_hdr, _) = http_post(&format!("/pair/{token}/api/handshake"), &rogue_body);
        assert!(rogue_hdr.starts_with("HTTP/1.1 409"));

        let call_action = |act: &LanClientAction| -> LanServerResponse {
            let frame = encrypt_v2_json(&k_enc, act).unwrap();
            let (h, b) = http_post(
                &format!("/pair/{token}/api/action"),
                &serde_json::to_vec(&frame).unwrap(),
            );
            assert!(h.starts_with("HTTP/1.1 200 OK"), "unexpected status: {h}");
            let r_frame: V2CipherFrame = serde_json::from_slice(&b).unwrap();
            decrypt_v2_json(&k_enc, &r_frame).unwrap()
        };

        // Step 1: Confirm SAS
        assert_eq!(
            call_action(&LanClientAction::ConfirmSas),
            LanServerResponse::SasConfirmed
        );

        // Step 2 & 3: Account triggers push -> cancel -> fallback to password -> 2FA -> complete!
        assert_eq!(
            call_action(&LanClientAction::SubmitAccount {
                account: "push_user".into()
            }),
            LanServerResponse::PushSent {
                account_masked: "pu***er".into(),
                serial_num: "88".into()
            }
        );
        assert!(matches!(
            call_action(&LanClientAction::CancelPush),
            LanServerResponse::FallbackPassword { .. }
        ));
        assert!(matches!(
            call_action(&LanClientAction::SubmitCredential {
                channel: CredentialChannel::Password,
                secret: "wrong".into()
            }),
            LanServerResponse::RetryError { .. }
        ));
        assert!(matches!(
            call_action(&LanClientAction::SubmitCredential {
                channel: CredentialChannel::Password,
                secret: "need2fa_pass".into()
            }),
            LanServerResponse::NeedSecondaryOtp { .. }
        ));

        // Also test near-16KiB header + 4KiB body (`header_end + content_len > 16384`) without panic,
        // switching from blocked static password to 6-char Daoyu dynamic code (`BSTFMV`)!
        let valid_otp_frame = serde_json::to_vec(
            &encrypt_v2_json(
                &k_enc,
                &LanClientAction::SubmitCredential {
                    channel: CredentialChannel::DaoyuOtp,
                    secret: "BSTFMV".into(),
                },
            )
            .unwrap(),
        )
        .unwrap();
        let mut padded_body = valid_otp_frame;
        padded_body.extend(std::iter::repeat_n(b' ', 3500));
        {
            let big_header_val = "x".repeat(14_500);
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let req = format!(
                "POST /pair/{token}/api/action HTTP/1.1\r\nHost: localhost\r\nX-Pad: {big_header_val}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                padded_body.len()
            );
            s.write_all(req.as_bytes()).unwrap();
            s.write_all(&padded_body).unwrap();
            let mut raw = Vec::new();
            s.read_to_end(&mut raw).unwrap();
            let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
            let hdr = String::from_utf8_lossy(&raw[..split]);
            assert!(hdr.starts_with("HTTP/1.1 200 OK"), "unexpected status on large header+body: {hdr}");
            let r_frame: V2CipherFrame = serde_json::from_slice(&raw[split + 4..]).unwrap();
            let resp: LanServerResponse = decrypt_v2_json(&k_enc, &r_frame).unwrap();
            assert_eq!(
                resp,
                LanServerResponse::Authenticated {
                    account_masked: "fa***ck".into()
                }
            );
        }

        match session.wait().unwrap() {
            LanV2SessionResult::Authenticated(out) => assert_eq!(out, "TICKET_OK_OTP"),
            _ => panic!("expected Authenticated"),
        }

        // Verify handheld emitted the exact same 4-digit SAS as the client derived!
        let recorded = events.lock().unwrap();
        assert_eq!(
            recorded.first(),
            Some(&LanUiEvent::HandshakeReady {
                sas_code: client_sas
            })
        );
        // Ephemeral port must be torn down immediately
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    #[test]
    fn rejects_invalid_token_and_destroys_listener_after_single_encrypted_post() {
        let session = EphemeralLanAuthSession::start(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            "127.0.0.1",
            Duration::from_secs(10),
        )
        .unwrap();
        let port = session.ticket().listen_port;
        let token = session.ticket().pair_token.clone();

        {
            let mut bad = TcpStream::connect(("127.0.0.1", port)).unwrap();
            bad.write_all(b"GET /pair/wrong_token HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .unwrap();
            let mut resp = String::new();
            bad.read_to_string(&mut resp).unwrap();
            assert!(resp.starts_with("HTTP/1.1 403"));
        }

        let server_pub_bytes = {
            let mut good = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let req = format!("GET /pair/{token} HTTP/1.1\r\nHost: localhost\r\n\r\n");
            good.write_all(req.as_bytes()).unwrap();
            let mut resp = String::new();
            good.read_to_string(&mut resp).unwrap();
            assert!(resp.starts_with("HTTP/1.1 200 OK"));
            let marker = "const SERVER_PUB_B64 = \"";
            let start = resp.find(marker).unwrap() + marker.len();
            let end = resp[start..].find('"').unwrap() + start;
            let decoded = B64.decode(&resp[start..end]).unwrap();
            let arr: [u8; 32] = decoded.try_into().unwrap();
            arr
        };

        let _idle1 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let _idle2 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        thread::sleep(Duration::from_millis(20));

        let sub = CompanionSubmission {
            mode: CompanionAuthMode::DaoyuOtp,
            account: "13800138000".into(),
            secret: "BSTFMV".into(),
            otp: String::new(),
        };
        let env = encrypt_submission_for_server(&server_pub_bytes, &token, &sub).unwrap();
        let body = serde_json::to_vec(&env).unwrap();
        {
            let mut post = TcpStream::connect(("127.0.0.1", port)).unwrap();
            post.set_nodelay(true).unwrap();
            let req = format!(
                "POST /pair/{token}/submit HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            post.write_all(req.as_bytes()).unwrap();
            post.flush().unwrap();
            thread::sleep(Duration::from_millis(20));
            post.write_all(&body).unwrap();
            post.flush().unwrap();
            let mut resp = String::new();
            post.read_to_string(&mut resp).unwrap();
            assert!(resp.contains("\"ok\":true"));
        }

        match session.wait().unwrap() {
            LanSessionResult::Submitted(got) => {
                assert_eq!(got.mode, CompanionAuthMode::DaoyuOtp);
                assert_eq!(got.secret, "BSTFMV");
            }
            _ => panic!("expected Submitted result"),
        }
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    #[test]
    fn matches_cross_language_shared_kat_vector_and_redacts_pairing_ticket_debug() {
        let mut client_sk_bytes = [0u8; 32];
        let mut server_sk_bytes = [0u8; 32];
        for i in 0..32 {
            client_sk_bytes[i] = (i as u8) + 1;
            server_sk_bytes[i] = 0xa1 + (i as u8);
        }
        let client_sk = StaticSecret::from(client_sk_bytes);
        let server_sk = StaticSecret::from(server_sk_bytes);
        let client_pk = *PublicKey::from(&client_sk).as_bytes();
        let server_pk = *PublicKey::from(&server_sk).as_bytes();
        let pair_token = "00112233445566778899aabbccddeeff";

        assert_eq!(
            B64URL_NOPAD.encode(client_pk),
            "B6N8vBQgk8i3VdwbEOhstCY3StFqqFPtC9_AsrhtHHw"
        );
        assert_eq!(
            B64URL_NOPAD.encode(server_pk),
            "rUOL-uMfbAk9YdQzklXqeYCSyfrdB7l4J_Swrp3ufBw"
        );

        let (c_key, c_sas) =
            derive_v2_session_keys(&client_sk, &server_pk, pair_token, &client_pk, &server_pk)
                .unwrap();
        let (s_key, s_sas) =
            derive_v2_session_keys(&server_sk, &client_pk, pair_token, &client_pk, &server_pk)
                .unwrap();
        assert_eq!(c_key, s_key);
        assert_eq!(
            B64URL_NOPAD.encode(c_key),
            "uiwYbSih3d6aqB4wZuaDfR96qIwH_opcB4hTgyEYTxk"
        );
        assert_eq!(c_sas, "3590");
        assert_eq!(s_sas, "3590");

        let nonce = [
            0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xa0, 0xb0, 0xc0,
        ];
        let frame =
            encrypt_v2_json_with_nonce(&c_key, &nonce, &LanClientAction::ConfirmSas).unwrap();
        assert_eq!(frame.nonce, "ECAwQFBgcICQoLDA");
        assert_eq!(
            frame.ciphertext,
            "byEoU8SQmQVy3T3I2HyYzrJZauTq3_cETdAcIlwEUgaxC-MCF-8"
        );

        // Low-order X25519 public key (all-zero point) must be rejected
        let zero_pk = [0u8; 32];
        assert!(
            derive_v2_session_keys(&client_sk, &zero_pk, pair_token, &client_pk, &zero_pk).is_err()
        );

        // LanPairingTicket Debug must redact token, pairing URL, and static PIN
        let ticket = LanPairingTicket {
            listen_port: 54321,
            pairing_url: "http://192.168.1.9:54321/pair/SECRET_PAIR_TOKEN_HEX#spk=abc".into(),
            pair_token: "SECRET_PAIR_TOKEN_HEX".into(),
            server_public_key_b64url: "pub_b64".into(),
            bundle_hash_b64url: "bh_b64".into(),
            verification_pin: "9876".into(),
            ttl: Duration::from_secs(180),
        };
        let dbg_str = format!("{ticket:?}");
        assert!(!dbg_str.contains("SECRET_PAIR_TOKEN_HEX"));
        assert!(!dbg_str.contains("9876"));
        assert!(dbg_str.contains("[REDACTED]"));
    }

    #[test]
    fn enforces_v2_negative_paths_replay_rejection_headers_and_ttl_expiry() {
        // 1. Short TTL expiry tears down session promptly
        let short_sess = EphemeralLanAuthV2Session::start(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            "127.0.0.1",
            Duration::from_millis(120),
            MockFiveStepBackend,
            None,
            |_| {},
        )
        .unwrap();
        let short_port = short_sess.ticket().listen_port;
        assert!(matches!(
            short_sess.wait().unwrap(),
            LanV2SessionResult::TimedOut
        ));
        assert!(TcpStream::connect(("127.0.0.1", short_port)).is_err());

        // 2. Full negative matrix: Host/Origin/CSRF, 403 pre-handshake, 403 pre-SAS, 400 bad tag,
        //    and 400 AEAD replay. (410 post-completion is asserted separately by
        //    `returns_410_gone_for_action_after_session_completion`.)
        let session = EphemeralLanAuthV2Session::start(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            "127.0.0.1",
            Duration::from_secs(10),
            MockFiveStepBackend,
            None,
            |_| {},
        )
        .unwrap();
        let port = session.ticket().listen_port;
        let token = session.ticket().pair_token.clone();
        let spk_b64 = session.ticket().server_public_key_b64url.clone();
        assert!(session.ticket().pairing_url.contains("&bh="));
        let server_pk: [u8; 32] = decode_b64_flexible(&spk_b64).unwrap().try_into().unwrap();

        let send_raw = |raw_req: &[u8]| -> (String, Vec<u8>) {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(raw_req).unwrap();
            let mut raw = Vec::new();
            s.read_to_end(&mut raw).unwrap();
            let split = find_subslice(&raw, b"\r\n\r\n").unwrap();
            (
                String::from_utf8_lossy(&raw[..split]).into_owned(),
                raw[split + 4..].to_vec(),
            )
        };

        // DNS rebinding Host rejection
        let (rebind_hdr, _) = send_raw(
            format!("GET /pair/{token}/api/meta HTTP/1.1\r\nHost: evil.rebind.test\r\n\r\n")
                .as_bytes(),
        );
        assert!(rebind_hdr.starts_with("HTTP/1.1 403"), "got: {rebind_hdr}");

        // Cross-origin POST rejection
        let (csrf_hdr, _) = send_raw(
            format!(
                "POST /pair/{token}/api/handshake HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://evil.example\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
            )
            .as_bytes(),
        );
        assert!(csrf_hdr.starts_with("HTTP/1.1 403"), "got: {csrf_hdr}");

        // Simple-form Content-Type rejection
        let (ct_hdr, _) = send_raw(
            format!(
                "POST /pair/{token}/api/handshake HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\n{{}}"
            )
            .as_bytes(),
        );
        assert!(ct_hdr.starts_with("HTTP/1.1 415"), "got: {ct_hdr}");

        let post_json = |route: &str, body: &[u8]| -> (String, Vec<u8>) {
            let mut req = format!(
                "POST {route} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .into_bytes();
            req.extend_from_slice(body);
            send_raw(&req)
        };

        // Pre-handshake `/api/action` -> 403 Forbidden
        let dummy_frame = serde_json::to_vec(&V2CipherFrame {
            nonce: B64URL_NOPAD.encode([1u8; 12]),
            ciphertext: B64URL_NOPAD.encode([2u8; 32]),
        })
        .unwrap();
        let (pre_hs_hdr, _) = post_json(&format!("/pair/{token}/api/action"), &dummy_frame);
        assert!(pre_hs_hdr.starts_with("HTTP/1.1 403"), "got: {pre_hs_hdr}");

        // Handshake
        let client_sk = StaticSecret::from([0x42u8; 32]);
        let client_pk = *PublicKey::from(&client_sk).as_bytes();
        let (k_enc, _) =
            derive_v2_session_keys(&client_sk, &server_pk, &token, &client_pk, &server_pk).unwrap();
        let hs_body = serde_json::to_vec(&serde_json::json!({
            "clientPublicKey": B64URL_NOPAD.encode(client_pk)
        }))
        .unwrap();
        let (hs_hdr, _) = post_json(&format!("/pair/{token}/api/handshake"), &hs_body);
        assert!(hs_hdr.starts_with("HTTP/1.1 200 OK"));

        // Tampered Poly1305 tag -> 400 Bad Request (and must NOT burn the nonce!)
        let valid_sas_frame = encrypt_v2_json(&k_enc, &LanClientAction::ConfirmSas).unwrap();
        let mut tampered_ct = decode_b64_flexible(&valid_sas_frame.ciphertext).unwrap();
        *tampered_ct.last_mut().unwrap() ^= 0x01;
        let bad_frame_bytes = serde_json::to_vec(&V2CipherFrame {
            nonce: valid_sas_frame.nonce.clone(),
            ciphertext: B64URL_NOPAD.encode(&tampered_ct),
        })
        .unwrap();
        let (bad_tag_hdr, _) = post_json(&format!("/pair/{token}/api/action"), &bad_frame_bytes);
        assert!(
            bad_tag_hdr.starts_with("HTTP/1.1 400"),
            "got: {bad_tag_hdr}"
        );

        // Pre-SAS credential submission -> 403 Forbidden
        let pre_sas_cred = serde_json::to_vec(
            &encrypt_v2_json(
                &k_enc,
                &LanClientAction::SubmitAccount {
                    account: "push_user".into(),
                },
            )
            .unwrap(),
        )
        .unwrap();
        let (pre_sas_hdr, _) = post_json(&format!("/pair/{token}/api/action"), &pre_sas_cred);
        assert!(
            pre_sas_hdr.starts_with("HTTP/1.1 403"),
            "got: {pre_sas_hdr}"
        );

        // Valid ConfirmSas succeeds (same nonce whose tampered copy was rejected above!)
        let valid_sas_bytes = serde_json::to_vec(&valid_sas_frame).unwrap();
        let (ok_sas_hdr, _) = post_json(&format!("/pair/{token}/api/action"), &valid_sas_bytes);
        assert!(ok_sas_hdr.starts_with("HTTP/1.1 200 OK"));

        // Replaying the exact same `valid_sas_frame` MUST be rejected with 400 Bad Request!
        let (replay_hdr, replay_body) =
            post_json(&format!("/pair/{token}/api/action"), &valid_sas_bytes);
        assert!(replay_hdr.starts_with("HTTP/1.1 400"), "got: {replay_hdr}");
        assert!(String::from_utf8_lossy(&replay_body).contains("replayed"));

        session.cancel();
    }

    #[test]
    fn verifies_static_dist_sha256_manifest_and_rejects_tampered_dist() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "sharlayan-lan-dist-test-{}-{}",
            std::process::id(),
            rand::thread_rng().next_u64()
        ));
        fs::create_dir_all(tmp_dir.join("assets")).unwrap();
        let index_bytes = b"<!doctype html><html><script src=\"/assets/app.js\"></script></html>";
        let js_bytes = b"console.log('verified-lan-bundle');";
        fs::write(tmp_dir.join("index.html"), index_bytes).unwrap();
        fs::write(tmp_dir.join("assets/app.js"), js_bytes).unwrap();

        let sums = format!(
            "{}  assets/app.js\n{}  index.html\n",
            hex_lower(&Sha256::digest(js_bytes)),
            hex_lower(&Sha256::digest(index_bytes)),
        );
        fs::write(tmp_dir.join("sha256sums.txt"), sums).unwrap();

        // 1. Valid manifest serves verified snapshot and blocks `sha256sums.txt` exposure
        {
            let sess = EphemeralLanAuthV2Session::start(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                "127.0.0.1",
                Duration::from_secs(5),
                MockFiveStepBackend,
                Some(tmp_dir.clone()),
                |_| {},
            )
            .unwrap();
            let port = sess.ticket().listen_port;
            let tok = sess.ticket().pair_token.clone();

            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(
                format!("GET /pair/{tok} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes(),
            )
            .unwrap();
            let mut resp = String::new();
            s.read_to_string(&mut resp).unwrap();
            assert!(resp.starts_with("HTTP/1.1 200 OK"));
            assert!(resp.contains("/assets/app.js"));

            // sha256sums.txt must not be served
            let mut s2 = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s2.write_all(
                format!(
                    "GET /pair/{tok}/sha256sums.txt HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
            let mut resp2 = String::new();
            s2.read_to_string(&mut resp2).unwrap();
            assert!(resp2.starts_with("HTTP/1.1 403"));
        }

        // 2. Tampering `assets/app.js` causes manifest verification to reject the dist and fall back
        fs::write(tmp_dir.join("assets/app.js"), b"evil_keylogger()").unwrap();
        assert!(load_verified_web_dist(&tmp_dir, false).is_none());

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn rejects_auto_discovered_web_dist_when_pinned_manifest_sha256_mismatches() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "sharlayan-lan-dist-pin-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(tmp_dir.join("assets")).unwrap();

        let index_bytes = b"<!doctype html><html><body>ok</body></html>";
        let js_bytes = b"console.log('pinned');";
        fs::write(tmp_dir.join("index.html"), index_bytes).unwrap();
        fs::write(tmp_dir.join("assets/app.js"), js_bytes).unwrap();

        let h_index = hex_lower(&Sha256::digest(index_bytes));
        let h_js = hex_lower(&Sha256::digest(js_bytes));
        let sums = format!("{h_index}  index.html\n{h_js}  assets/app.js\n");
        fs::write(tmp_dir.join("sha256sums.txt"), &sums).unwrap();

        let actual_manifest_sha256 = hex_lower(&Sha256::digest(sums.as_bytes()));
        let wrong_manifest_sha256 = "0".repeat(64);
        assert_ne!(actual_manifest_sha256, wrong_manifest_sha256);

        // Matching SHARLAYAN_LAN_DIST_SHA256 pin (case-insensitive / trimmed) accepts auto-discovered dist
        let upper_padded = format!("  {} \n", actual_manifest_sha256.to_ascii_uppercase());
        assert!(
            load_verified_web_dist_with_pin(&tmp_dir, true, Some(&upper_padded)).is_some(),
            "matching pinned manifest SHA-256 must be accepted for auto-discovered dist"
        );

        // Mismatched SHARLAYAN_LAN_DIST_SHA256 pin rejects auto-discovered dist fail-closed
        assert!(
            load_verified_web_dist_with_pin(&tmp_dir, true, Some(&wrong_manifest_sha256)).is_none(),
            "mismatched pinned manifest SHA-256 must reject auto-discovered dist"
        );

        // Explicit override directory (`is_auto_discovered = false`) still bypasses the compile-time pin
        assert!(
            load_verified_web_dist_with_pin(&tmp_dir, false, Some(&wrong_manifest_sha256))
                .is_some(),
            "explicit dist directory should bypass compile-time auto-discovery pin"
        );

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn saturates_connection_slots_with_503_then_times_out_slowloris_with_408_and_recovers() {
        let sess = EphemeralLanAuthV2Session::start(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            "127.0.0.1",
            Duration::from_secs(20),
            MockFiveStepBackend,
            None,
            |_| {},
        )
        .unwrap();
        let port = sess.ticket().listen_port;
        let tok = sess.ticket().pair_token.clone();

        // Open `MAX_CONCURRENT_LAN_CONNS + 1` half-open Slowloris connections that send partial
        // headers without `\r\n\r\n`. Each accepted socket holds one slot until HTTP_REQUEST_DEADLINE,
        // so every connection past the cap must be refused with 503 immediately.
        let mut slow_conns = Vec::new();
        for _ in 0..=MAX_CONCURRENT_LAN_CONNS {
            let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
            c.write_all(b"GET /pair/slow HTTP/1.1\r\nHost: localhost")
                .unwrap();
            slow_conns.push(c);
        }

        // Wait for HTTP_REQUEST_DEADLINE (5s) + margin while collecting the immediate 503: exactly
        // one socket is refused, every other socket receives 408 and closes!
        let mut refused = 0;
        let mut timed_out = 0;
        for mut c in slow_conns {
            c.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            // A 503 slot closes with the partial request still unread, so the kernel may deliver an
            // RST after the response bytes; treat it as a completed response.
            let mut resp = String::new();
            let mut chunk = [0u8; 4096];
            loop {
                match c.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => resp.push_str(&String::from_utf8_lossy(&chunk[..n])),
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
                    Err(e) => panic!("failed reading saturated connection: {e}"),
                }
            }
            if resp.starts_with("HTTP/1.1 503") {
                assert!(
                    resp.contains("Too Many Concurrent Connections"),
                    "unexpected 503 body: {resp}"
                );
                refused += 1;
            } else if resp.starts_with("HTTP/1.1 408") {
                timed_out += 1;
            } else {
                panic!("expected 503 or 408 on saturated slot, got: {resp}");
            }
        }
        assert_eq!(
            refused, 1,
            "expected exactly one 503 past {MAX_CONCURRENT_LAN_CONNS} slots"
        );
        assert_eq!(
            timed_out, MAX_CONCURRENT_LAN_CONNS,
            "expected every occupied slot to time out with 408"
        );

        // Legitimate client request immediately succeeds afterward
        let mut ok_conn = TcpStream::connect(("127.0.0.1", port)).unwrap();
        ok_conn
            .write_all(
                format!("GET /pair/{tok}/api/meta HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes(),
            )
            .unwrap();
        let mut ok_resp = String::new();
        ok_conn.read_to_string(&mut ok_resp).unwrap();
        assert!(ok_resp.starts_with("HTTP/1.1 200 OK"));
        sess.cancel();
    }

    #[test]
    fn returns_410_gone_for_action_after_session_completion() {
        // The listener is torn down once a session authenticates, so the documented 410 path is
        // reached by a connection that was already accepted while the final action was in flight.
        // Drive the production handler with an already-completed lock state over a real TCP socket
        // to assert the exact HTTP contract.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (mut server, _) = listener.accept().unwrap();

        let token = "0123456789abcdef0123456789abcdef";
        let frame = serde_json::to_vec(&V2CipherFrame {
            nonce: B64URL_NOPAD.encode([7u8; 12]),
            ciphertext: B64URL_NOPAD.encode([9u8; 48]),
        })
        .unwrap();
        let request = format!(
            "POST /pair/{token}/api/action HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            frame.len()
        );
        client.write_all(request.as_bytes()).unwrap();
        client.write_all(&frame).unwrap();

        let authority =
            AllowedHttpAuthority::new(IpAddr::V4(Ipv4Addr::LOCALHOST), "127.0.0.1", port);
        let hs_lock = Mutex::new(Some(HandshakeLockState {
            client_public_bytes: [0x42u8; 32],
            session_key: [0x24u8; 32],
            sas_code: "1234".into(),
            sas_confirmed: true,
            completed: true,
            seen_nonces: HashSet::new(),
        }));
        let action_gate = Mutex::new(());
        let server_secret = StaticSecret::from([0x11u8; 32]);
        let server_pub_bytes = *PublicKey::from(&server_secret).as_bytes();

        let finished = handle_v2_http_conn(
            &mut server,
            &authority,
            token,
            &server_secret,
            &server_pub_bytes,
            "spk_b64",
            "bh_b64",
            30,
            None,
            &hs_lock,
            &action_gate,
            &MockFiveStepBackend,
            &|_| {},
        );
        assert!(finished.is_none(), "completed session must not emit output");

        drop(server);
        let mut resp = String::new();
        client.read_to_string(&mut resp).unwrap();
        assert!(
            resp.starts_with("HTTP/1.1 410 Gone"),
            "expected 410 Gone after completion, got: {resp}"
        );
        assert!(resp.contains("session already completed"));
    }
}
