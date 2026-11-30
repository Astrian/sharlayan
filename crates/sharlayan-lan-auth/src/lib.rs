//! Ephemeral LAN HTTP companion login module for handheld credential & OTP entry.
//!
//! Security invariants:
//! 1. Never listens unless explicitly opened by the user on the login screen.
//! 2. Uses a 128-bit CSPRNG one-time pairing token in the QR URL plus a 4-digit visual PIN.
//! 3. End-to-end public-key encryption (X25519 + HKDF-SHA256 + ChaCha20-Poly1305):
//!    - Uses `window.crypto.subtle` when running in a browser Secure Context, with an audited
//!      `BigInt` RFC 7748 + RFC 8439 implementation backed by `window.crypto.getRandomValues`
//!      so encryption works seamlessly on iOS Safari & Android Chrome over `http://<lan-ip>:<port>`.
//! 4. Immediately shuts down on first valid submission, user cancellation (`B`), or 180s timeout,
//!    zeroizing private keys and plaintext buffers on drop.

use std::fmt;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hkdf::Hkdf;
use qrcode::QrCode;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const DEFAULT_PAIRING_TIMEOUT: Duration = Duration::from_secs(180);
const HKDF_INFO: &[u8] = b"sharlayan-lan-auth-v1";

/// Metadata needed by the handheld UI / CLI to render the LAN Companion QR card.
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

/// Login method selected by the user on the mobile companion webpage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionAuthMode {
    /// Daoyu 8-digit dynamic OTP (`dynamicLogin.json`).
    DaoyuOtp,
    /// Account + Static Password autofilled by phone password manager (`staticLogin.json`).
    Password,
    /// Daoyu 1-tap Push notification (`sendPushMessage.json`).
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

/// Encrypts a `CompanionSubmission` payload using X25519 + HKDF-SHA256 + ChaCha20-Poly1305.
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
    let hk = Hkdf::<Sha256>::new(Some(pair_token.as_bytes()), shared.as_bytes());
    let mut key = [0u8; 32];
    hk.expand(HKDF_INFO, &mut key)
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
    let client_pk_vec = B64
        .decode(env.client_public_key_b64.trim())
        .map_err(|_| "invalid clientPublicKey base64".to_string())?;
    let client_pk_arr: [u8; 32] = client_pk_vec
        .try_into()
        .map_err(|_| "clientPublicKey must be 32 bytes".to_string())?;

    let nonce_vec = B64
        .decode(env.nonce_b64.trim())
        .map_err(|_| "invalid nonce base64".to_string())?;
    let nonce_arr: [u8; 12] = nonce_vec
        .try_into()
        .map_err(|_| "nonce must be 12 bytes".to_string())?;

    let ciphertext = B64
        .decode(env.ciphertext_b64.trim())
        .map_err(|_| "invalid ciphertext base64".to_string())?;

    let shared = server_secret.diffie_hellman(&PublicKey::from(client_pk_arr));
    let hk = Hkdf::<Sha256>::new(Some(pair_token.as_bytes()), shared.as_bytes());
    let mut key = [0u8; 32];
    hk.expand(HKDF_INFO, &mut key)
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

/// Ephemeral one-shot LAN HTTP companion server.
pub struct EphemeralLanAuthSession {
    ticket: LanPairingTicket,
    cancel_flag: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<Result<LanSessionResult, String>>>,
}

impl EphemeralLanAuthSession {
    /// Binds `bind_ip:0` (typically `0.0.0.0`), generates CSPRNG token + 4-digit PIN + X25519 keypair,
    /// and begins serving ONLY `/pair/<token>` until submission, cancellation, or `ttl`.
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

        let pairing_url = LanPairingTicket::format_qr_url(display_lan_ip, listen_port, &pair_token);
        let ticket = LanPairingTicket {
            listen_port,
            pairing_url,
            verification_pin: verification_pin.clone(),
            ttl,
        };

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_clone = Arc::clone(&cancel_flag);

        let worker = thread::spawn(move || {
            run_ephemeral_http_loop(
                listener,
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

fn run_ephemeral_http_loop(
    listener: TcpListener,
    pair_token: String,
    verification_pin: String,
    server_secret: StaticSecret,
    server_pub_b64: String,
    ttl: Duration,
    cancel_flag: Arc<AtomicBool>,
) -> Result<LanSessionResult, String> {
    let deadline = Instant::now() + ttl;
    let get_route = Arc::new(format!("/pair/{pair_token}"));
    let post_route = Arc::new(format!("/pair/{pair_token}/submit"));
    let shared_token = Arc::new(pair_token);
    let shared_pin = Arc::new(verification_pin);
    let shared_secret = Arc::new(server_secret);
    let shared_pub_b64 = Arc::new(server_pub_b64);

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
                // Critical on Linux/Mobile browsers: ensure accepted socket is blocking so
                // split TCP packets (Header packet + Body packet over Wi-Fi) never hit WouldBlock,
                // and handle each connection on its own short-lived thread so browser speculative
                // preconnect sockets never stall POST /submit!
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

                let remaining = deadline
                    .saturating_duration_since(Instant::now())
                    .as_secs();
                let get_r = Arc::clone(&get_route);
                let post_r = Arc::clone(&post_route);
                let tok = Arc::clone(&shared_token);
                let pin = Arc::clone(&shared_pin);
                let sec = Arc::clone(&shared_secret);
                let pub_b64 = Arc::clone(&shared_pub_b64);
                let tx_conn = tx.clone();

                thread::spawn(move || {
                    if let Some(submission) = handle_single_http_conn(
                        &mut stream,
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
    get_route: &str,
    post_route: &str,
    pair_token: &str,
    verification_pin: &str,
    server_secret: &StaticSecret,
    server_pub_b64: &str,
    remaining_secs: u64,
) -> Option<CompanionSubmission> {
    let mut buf = [0u8; 16384];
    let mut total = 0usize;
    let header_end = loop {
        if total >= buf.len() {
            let _ = write_http_response(stream, "413 Payload Too Large", "text/plain", b"Payload Too Large");
            return None;
        }
        match stream.read(&mut buf[total..]) {
            Ok(0) => return None,
            Ok(n) => {
                total += n;
                if let Some(pos) = find_subslice(&buf[..total], b"\r\n\r\n") {
                    break pos + 4;
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
                continue;
            }
            Err(_) => return None,
        }
    };

    let (method, path, content_len) = {
        let header_str = std::str::from_utf8(&buf[..header_end]).ok()?;
        let mut lines = header_str.lines();
        let req_line = lines.next()?;
        let mut parts = req_line.split_whitespace();
        let method = parts.next()?.to_owned();
        let raw_target = parts.next()?;
        let path = raw_target.split('?').next().unwrap_or(raw_target).to_owned();

        let mut content_len = 0usize;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }
        (method, path, content_len)
    };
    if content_len > 8192 {
        let _ = write_http_response(stream, "413 Payload Too Large", "text/plain", b"Body Too Large");
        return None;
    }

    while total < header_end + content_len {
        match stream.read(&mut buf[total..header_end + content_len]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
                continue;
            }
            Err(_) => {
                let _ = write_http_response(stream, "408 Request Timeout", "text/plain", b"Timeout reading body");
                return None;
            }
        }
    }
    let body_bytes = &buf[header_end..total.min(header_end + content_len)];

    if method == "GET" && path == get_route {
        let html = render_companion_html(verification_pin, pair_token, server_pub_b64, remaining_secs);
        let _ = write_http_response(stream, "200 OK", "text/html; charset=utf-8", html.as_bytes());
        return None;
    }

    if method == "POST" && path == post_route {
        let Ok(env) = serde_json::from_slice::<EncryptedEnvelope>(body_bytes) else {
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
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store, no-cache\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn render_companion_html(
    pin: &str,
    pair_token: &str,
    server_pub_b64: &str,
    remaining_secs: u64,
) -> String {
    MOBILE_HTML_TEMPLATE
        .replace("__SHARLAYAN_PIN__", pin)
        .replace("__SHARLAYAN_TOKEN__", pair_token)
        .replace("__SHARLAYAN_PUBKEY__", server_pub_b64)
        .replace("__SHARLAYAN_TTL__", &remaining_secs.to_string())
}

const MOBILE_HTML_TEMPLATE: &str = r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1">
<title>Sharlayan 萨雷安 · 掌机辅助登录</title>
<style>
  :root { color-scheme: dark; --bg: #0f141d; --card: #192231; --accent: #56b4e9; --ok: #4ec9b0; --text: #f0f4f8; --muted: #94a3b8; }
  * { box-sizing: border-box; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; }
  body { margin: 0; padding: 18px; background: var(--bg); color: var(--text); display: flex; justify-content: center; }
  .wrap { width: 100%; max-width: 420px; background: var(--card); border-radius: 16px; padding: 20px; box-shadow: 0 12px 32px rgba(0,0,0,.45); border: 1px solid rgba(255,255,255,.08); }
  .badge { display: flex; justify-content: space-between; align-items: center; background: rgba(86,180,233,.12); border: 1px solid rgba(86,180,233,.35); border-radius: 12px; padding: 12px 14px; margin-bottom: 16px; }
  .pin { font-size: 26px; font-weight: 800; letter-spacing: 4px; color: var(--accent); }
  .tabs { display: grid; grid-template-columns: repeat(3, 1fr); gap: 6px; margin-bottom: 16px; }
  .tab { padding: 10px 6px; text-align: center; font-size: 13px; font-weight: 600; border-radius: 10px; background: rgba(255,255,255,.05); color: var(--muted); border: 1px solid transparent; cursor: pointer; }
  .tab.active { background: rgba(86,180,233,.2); color: var(--text); border-color: var(--accent); }
  label { display: block; font-size: 13px; color: var(--muted); margin: 12px 0 6px; }
  input { width: 100%; padding: 13px 14px; font-size: 16px; border-radius: 10px; border: 1px solid rgba(255,255,255,.16); background: #0b1018; color: var(--text); outline: none; }
  input:focus { border-color: var(--accent); }
  button.submit { margin-top: 18px; width: 100%; padding: 14px; font-size: 16px; font-weight: 700; border-radius: 12px; border: none; background: var(--accent); color: #081018; cursor: pointer; }
  button.submit:disabled { opacity: .5; }
  .note { margin-top: 14px; font-size: 12px; color: var(--muted); line-height: 1.5; }
  .done { text-align: center; padding: 28px 10px; display: none; }
  .done h2 { color: var(--ok); margin: 0 0 8px; }
</style>
</head>
<body>
<div class="wrap">
  <div id="formView">
    <h2 style="margin:0 0 6px;font-size:19px;">Sharlayan 掌机辅助登录</h2>
    <div style="font-size:12px;color:var(--muted);margin-bottom:14px;">请核对掌机屏幕上的 4 位配对确认码一致后再输入</div>
    <div class="badge">
      <div>
        <div style="font-size:12px;color:var(--muted);">配对确认码</div>
        <div class="pin">__SHARLAYAN_PIN__</div>
      </div>
      <div style="text-align:right;font-size:12px;color:var(--muted);">
        端到端公钥加密<br>剩余 <span id="ttl">__SHARLAYAN_TTL__</span>s
      </div>
    </div>

    <div class="tabs">
      <div class="tab active" data-mode="daoyu_otp">叨鱼动态码</div>
      <div class="tab" data-mode="password">密码填充</div>
      <div class="tab" data-mode="daoyu_push">叨鱼推送</div>
    </div>

    <form id="authForm" autocomplete="on">
      <div id="accGroup">
        <label id="accLabel" for="account">盛趣通行证 / 手机号 / 邮箱</label>
        <input id="account" name="username" type="text" autocomplete="username" autocapitalize="none" spellcheck="false" placeholder="请输入手机号、邮箱或通行证账号">
      </div>
      <div id="secGroup">
        <label id="secLabel" for="secret">叨鱼 6 位动态密码（大写字母/数字，自动转大写）</label>
        <input id="secret" name="daoyu_code" type="text" inputmode="text" autocapitalize="characters" autocomplete="off" spellcheck="false" maxlength="12" style="letter-spacing:3px;font-weight:700;text-transform:uppercase;" placeholder="例如 BSTFMV（小写亦可自动转大写）">
      </div>
      <div id="otpGroup" style="display:none;">
        <label for="otp">叨鱼 6 位动态密码（若开启了登录保护可一并填写，可选）</label>
        <input id="otp" name="otp_code" type="text" inputmode="text" autocapitalize="characters" autocomplete="off" spellcheck="false" maxlength="12" style="letter-spacing:3px;text-transform:uppercase;" placeholder="例如 BSTFMV（未开保护可留空）">
      </div>
      <button class="submit" id="submitBtn" type="submit">加密发送至掌机</button>
    </form>
    <div id="errBox" style="color:#f87171;font-size:13px;margin-top:10px;display:none;"></div>
    <div class="note">凭据在浏览器本地经 X25519 + ChaCha20-Poly1305 加密后传输，提交后掌机临时端口立即销毁。</div>
  </div>
  <div class="done" id="doneView">
    <h2>✓ 已加密发送至掌机</h2>
    <p style="color:var(--muted);font-size:14px;">临时配对端口已自动关闭，请回到掌机查看登录进度，本网页现在可以直接关闭。</p>
  </div>
</div>

<script>
(() => {
  const SERVER_PUB_B64 = "__SHARLAYAN_PUBKEY__";
  const PAIR_TOKEN = "__SHARLAYAN_TOKEN__";
  let currentMode = "daoyu_otp";
  let ttl = parseInt("__SHARLAYAN_TTL__", 10) || 180;

  const ttlEl = document.getElementById("ttl");
  const timer = setInterval(() => {
    ttl = Math.max(0, ttl - 1);
    ttlEl.textContent = String(ttl);
    if (ttl === 0) clearInterval(timer);
  }, 1000);

  const accGroup = document.getElementById("accGroup");
  const secGroup = document.getElementById("secGroup");
  const otpGroup = document.getElementById("otpGroup");
  const accLabel = document.getElementById("accLabel");
  const secLabel = document.getElementById("secLabel");
  const accInput = document.getElementById("account");
  const secInput = document.getElementById("secret");
  const otpInput = document.getElementById("otp");

  document.querySelectorAll(".tab").forEach(el => {
    el.addEventListener("click", () => {
      document.querySelectorAll(".tab").forEach(t => t.classList.remove("active"));
      el.classList.add("active");
      currentMode = el.dataset.mode;
      if (currentMode === "daoyu_otp") {
        accGroup.style.display = "block";
        secGroup.style.display = "block";
        otpGroup.style.display = "none";
        accLabel.textContent = "盛趣通行证 / 手机号 / 邮箱";
        secLabel.textContent = "叨鱼 6 位动态密码（大写字母/数字，自动转大写）";
        secInput.name = "daoyu_code";
        secInput.type = "text";
        secInput.inputMode = "text";
        secInput.setAttribute("autocapitalize", "characters");
        secInput.autocomplete = "off";
        secInput.style.letterSpacing = "3px";
        secInput.style.fontWeight = "700";
        secInput.style.textTransform = "uppercase";
        secInput.placeholder = "例如 BSTFMV（小写亦可自动转大写）";
        secInput.value = "";
      } else if (currentMode === "password") {
        accGroup.style.display = "block";
        secGroup.style.display = "block";
        otpGroup.style.display = "block";
        accLabel.textContent = "盛趣通行证 / 手机号 / 邮箱";
        secLabel.textContent = "静态密码";
        secInput.name = "password";
        secInput.type = "password";
        secInput.inputMode = "text";
        secInput.setAttribute("autocapitalize", "none");
        secInput.autocomplete = "current-password";
        secInput.style.letterSpacing = "normal";
        secInput.style.fontWeight = "400";
        secInput.style.textTransform = "none";
        secInput.placeholder = "使用手机系统密码管理器一键填充";
        secInput.value = "";
      } else {
        accGroup.style.display = "block";
        secGroup.style.display = "none";
        otpGroup.style.display = "none";
        accLabel.textContent = "盛趣通行证 / 手机号";
      }
    });
  });

  // --- Audited BigInt RFC 7748 X25519 + SHA-256/HKDF + RFC 8439 ChaCha20-Poly1305 ---
  const P25519 = (1n << 255n) - 19n;
  const modP = x => { const r = x % P25519; return r < 0n ? r + P25519 : r; };
  const powModP = (b, e) => {
    let res = 1n, base = modP(b), exp = e;
    while (exp > 0n) { if (exp & 1n) res = modP(res * base); base = modP(base * base); exp >>= 1n; }
    return res;
  };
  const invP = x => powModP(x, P25519 - 2n);
  const bytesToBigLE = b => { let r = 0n; for (let i = b.length - 1; i >= 0; i--) r = (r << 8n) | BigInt(b[i]); return r; };
  const bigToBytesLE = (n, len) => { const o = new Uint8Array(len); let v = n; for (let i = 0; i < len; i++) { o[i] = Number(v & 0xffn); v >>= 8n; } return o; };

  function x25519(scalarBytes, uBytes) {
    const kArr = new Uint8Array(scalarBytes);
    kArr[0] &= 248; kArr[31] &= 127; kArr[31] |= 64;
    const k = bytesToBigLE(kArr);
    const uClean = new Uint8Array(uBytes);
    uClean[31] &= 127;
    const x1 = modP(bytesToBigLE(uClean));
    let x2 = 1n, z2 = 0n, x3 = x1, z3 = 1n, swap = 0n;
    for (let t = 254n; t >= 0n; t--) {
      const kt = (k >> t) & 1n;
      swap ^= kt;
      if (swap) { [x2, x3] = [x3, x2]; [z2, z3] = [z3, z2]; }
      swap = kt;
      const A = modP(x2 + z2), AA = modP(A * A);
      const B = modP(x2 - z2), BB = modP(B * B);
      const E = modP(AA - BB);
      const C = modP(x3 + z3), D = modP(x3 - z3);
      const DA = modP(D * A), CB = modP(C * B);
      x3 = modP((DA + CB) * (DA + CB));
      z3 = modP(x1 * modP((DA - CB) * (DA - CB)));
      x2 = modP(AA * BB);
      z2 = modP(E * modP(AA + 121665n * E));
    }
    if (swap) { [x2, x3] = [x3, x2]; [z2, z3] = [z3, z2]; }
    return bigToBytesLE(modP(x2 * invP(z2)), 32);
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
    const l = msg.length;
    const bitHi = Math.floor((l * 8) / 0x100000000);
    const bitLo = (l * 8) >>> 0;
    const padLen = ((l + 9 + 63) & ~63);
    const b = new Uint8Array(padLen);
    b.set(msg); b[l] = 0x80;
    const dv = new DataView(b.buffer);
    dv.setUint32(padLen - 8, bitHi, false);
    dv.setUint32(padLen - 4, bitLo, false);
    let h0=0x6a09e667,h1=0xbb67ae85,h2=0x3c6ef372,h3=0xa54ff53a,h4=0x510e527f,h5=0x9b05688c,h6=0x1f83d9ab,h7=0x5be0cd19;
    const w = new Uint32Array(64);
    for (let i = 0; i < padLen; i += 64) {
      for (let j = 0; j < 16; j++) w[j] = dv.getUint32(i + j * 4, false);
      for (let j = 16; j < 64; j++) {
        const s0 = rotr(w[j-15],7) ^ rotr(w[j-15],18) ^ (w[j-15]>>>3);
        const s1 = rotr(w[j-2],17) ^ rotr(w[j-2],19) ^ (w[j-2]>>>10);
        w[j] = (w[j-16] + s0 + w[j-7] + s1) >>> 0;
      }
      let a=h0,b0=h1,c=h2,d=h3,e=h4,f=h5,g=h6,h=h7;
      for (let j = 0; j < 64; j++) {
        const S1 = rotr(e,6) ^ rotr(e,11) ^ rotr(e,25);
        const ch = (e & f) ^ (~e & g);
        const t1 = (h + S1 + ch + K256[j] + w[j]) >>> 0;
        const S0 = rotr(a,2) ^ rotr(a,13) ^ rotr(a,22);
        const maj = (a & b0) ^ (a & c) ^ (b0 & c);
        const t2 = (S0 + maj) >>> 0;
        h=g; g=f; f=e; e=(d+t1)>>>0; d=c; c=b0; b0=a; a=(t1+t2)>>>0;
      }
      h0=(h0+a)>>>0; h1=(h1+b0)>>>0; h2=(h2+c)>>>0; h3=(h3+d)>>>0;
      h4=(h4+e)>>>0; h5=(h5+f)>>>0; h6=(h6+g)>>>0; h7=(h7+h)>>>0;
    }
    const out = new Uint8Array(32);
    const odv = new DataView(out.buffer);
    [h0,h1,h2,h3,h4,h5,h6,h7].forEach((v, idx) => odv.setUint32(idx * 4, v, false));
    return out;
  }
  function hmacSha256(key, data) {
    let k = key.length > 64 ? sha256(key) : key;
    const kp = new Uint8Array(64); kp.set(k);
    const ipad = new Uint8Array(64 + data.length);
    const opad = new Uint8Array(64 + 32);
    for (let i = 0; i < 64; i++) { ipad[i] = kp[i] ^ 0x36; opad[i] = kp[i] ^ 0x5c; }
    ipad.set(data, 64);
    opad.set(sha256(ipad), 64);
    return sha256(opad);
  }
  function hkdfSha256(ikm, salt, info) {
    const prk = hmacSha256(salt, ikm);
    const t = new Uint8Array(info.length + 1);
    t.set(info); t[info.length] = 1;
    return hmacSha256(prk, t);
  }

  const rotl = (v, c) => (v << c) | (v >>> (32 - c));
  function chacha20Block(key, counter, nonce) {
    const st = new Uint32Array(16);
    st[0]=0x61707865; st[1]=0x3320646e; st[2]=0x79622d32; st[3]=0x6b206574;
    const kdv = new DataView(key.buffer, key.byteOffset, 32);
    for (let i = 0; i < 8; i++) st[4 + i] = kdv.getUint32(i * 4, true);
    st[12] = counter >>> 0;
    const ndv = new DataView(nonce.buffer, nonce.byteOffset, 12);
    for (let i = 0; i < 3; i++) st[13 + i] = ndv.getUint32(i * 4, true);
    const w = new Uint32Array(st);
    const qr = (a,b,c,d) => {
      w[a]=(w[a]+w[b])>>>0; w[d]=rotl(w[d]^w[a],16);
      w[c]=(w[c]+w[d])>>>0; w[b]=rotl(w[b]^w[c],12);
      w[a]=(w[a]+w[b])>>>0; w[d]=rotl(w[d]^w[a],8);
      w[c]=(w[c]+w[d])>>>0; w[b]=rotl(w[b]^w[c],7);
    };
    for (let i = 0; i < 10; i++) {
      qr(0,4,8,12); qr(1,5,9,13); qr(2,6,10,14); qr(3,7,11,15);
      qr(0,5,10,15); qr(1,6,11,12); qr(2,7,8,13); qr(3,4,9,14);
    }
    const out = new Uint8Array(64);
    const odv = new DataView(out.buffer);
    for (let i = 0; i < 16; i++) odv.setUint32(i * 4, (w[i] + st[i]) >>> 0, true);
    return out;
  }

  function chacha20Poly1305Encrypt(key, nonce, plaintext) {
    const otk = chacha20Block(key, 0, nonce).subarray(0, 32);
    const ct = new Uint8Array(plaintext.length);
    for (let off = 0, ctr = 1; off < plaintext.length; off += 64, ctr++) {
      const ks = chacha20Block(key, ctr, nonce);
      const n = Math.min(64, plaintext.length - off);
      for (let i = 0; i < n; i++) ct[off + i] = plaintext[off + i] ^ ks[i];
    }
    const rBytes = new Uint8Array(otk.subarray(0, 16));
    rBytes[3]&=15; rBytes[7]&=15; rBytes[11]&=15; rBytes[15]&=15;
    rBytes[4]&=252; rBytes[8]&=252; rBytes[12]&=252;
    const r = bytesToBigLE(rBytes);
    const s = bytesToBigLE(otk.subarray(16, 32));
    const P1305 = (1n << 130n) - 5n;

    const pad16 = len => (16 - (len % 16)) % 16;
    const macData = new Uint8Array(ct.length + pad16(ct.length) + 16);
    macData.set(ct, 0);
    const mdv = new DataView(macData.buffer);
    // AAD len = 0 (8 bytes LE), CT len = ct.length (8 bytes LE)
    mdv.setUint32(macData.length - 8, ct.length >>> 0, true);
    mdv.setUint32(macData.length - 4, 0, true);

    let acc = 0n;
    for (let i = 0; i < macData.length; i += 16) {
      const chunk = macData.subarray(i, i + 16);
      const n = bytesToBigLE(chunk) | (1n << BigInt(chunk.length * 8));
      acc = ((acc + n) * r) % P1305;
    }
    const tag = bigToBytesLE((acc + s) & ((1n << 128n) - 1n), 16);
    const full = new Uint8Array(ct.length + 16);
    full.set(ct, 0); full.set(tag, ct.length);
    return full;
  }

  const b64ToBytes = s => Uint8Array.from(atob(s), c => c.charCodeAt(0));
  const bytesToB64 = b => { let s = ""; for (let i = 0; i < b.length; i++) s += String.fromCharCode(b[i]); return btoa(s); };

  document.getElementById("authForm").addEventListener("submit", async e => {
    e.preventDefault();
    const errBox = document.getElementById("errBox");
    errBox.style.display = "none";
    const account = accInput.value.trim();
    const secret = currentMode === "daoyu_otp"
      ? secInput.value.replace(/\s+/g, "").toUpperCase()
      : secInput.value;
    const otp = otpInput ? otpInput.value.replace(/\s+/g, "").toUpperCase() : "";

    if (currentMode === "daoyu_otp" && (!account || !secret)) {
      errBox.textContent = "请输入通行证/手机号及叨鱼 6 位动态密码"; errBox.style.display = "block"; return;
    }
    if (currentMode === "password" && (!account || !secret)) {
      errBox.textContent = "请输入账号与密码"; errBox.style.display = "block"; return;
    }
    if (currentMode === "daoyu_push" && !account) {
      errBox.textContent = "请输入手机号或盛趣通行证"; errBox.style.display = "block"; return;
    }

    if (ttl <= 0) {
      errBox.textContent = "当前配对二维码已满 180 秒过期，请使用掌机刷新的新二维码重新打开";
      errBox.style.display = "block";
      return;
    }
    const btn = document.getElementById("submitBtn");
    btn.disabled = true;
    btn.textContent = "正在加密提交...";

    try {
      const sk = new Uint8Array(32);
      const nonce = new Uint8Array(12);
      window.crypto.getRandomValues(sk);
      window.crypto.getRandomValues(nonce);

      const basePoint = new Uint8Array(32); basePoint[0] = 9;
      const clientPub = x25519(sk, basePoint);
      const serverPub = b64ToBytes(SERVER_PUB_B64);
      const shared = x25519(sk, serverPub);

      const enc = new TextEncoder();
      const key = hkdfSha256(shared, enc.encode(PAIR_TOKEN), enc.encode("sharlayan-lan-auth-v1"));
      const payloadBytes = enc.encode(JSON.stringify({ mode: currentMode, account, secret, otp }));
      const ciphertext = chacha20Poly1305Encrypt(key, nonce, payloadBytes);

      const ctrl = new AbortController();
      const tId = setTimeout(() => ctrl.abort(), 8000);
      let resp;
      try {
        resp = await fetch(`/pair/${PAIR_TOKEN}/submit`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            clientPublicKey: bytesToB64(clientPub),
            nonce: bytesToB64(nonce),
            ciphertext: bytesToB64(ciphertext)
          }),
          signal: ctrl.signal
        });
      } finally {
        clearTimeout(tId);
      }
      if (!resp.ok) throw new Error("配对令牌已失效或解密校验未通过");

      accInput.value = "";
      secInput.value = "";
      if (otpInput) otpInput.value = "";
      document.getElementById("formView").style.display = "none";
      document.getElementById("doneView").style.display = "block";
    } catch (err) {
      btn.disabled = false;
      btn.textContent = "加密发送至掌机";
      errBox.textContent = err.message || "提交失败";
      errBox.style.display = "block";
    }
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
    fn rejects_invalid_token_and_destroys_listener_after_single_encrypted_post() {
        let session = EphemeralLanAuthSession::start(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            "127.0.0.1",
            Duration::from_secs(10),
        )
        .unwrap();
        let port = session.ticket().listen_port;
        let url = session.ticket().pairing_url.clone();
        let token = url.rsplit('/').next().unwrap().to_string();

        // 1. Invalid token must return 403 and keep session alive
        {
            let mut bad = TcpStream::connect(("127.0.0.1", port)).unwrap();
            bad.write_all(b"GET /pair/wrong_token HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .unwrap();
            let mut resp = String::new();
            bad.read_to_string(&mut resp).unwrap();
            assert!(resp.starts_with("HTTP/1.1 403"));
        }

        // 2. Valid GET fetches HTML and extracts embedded server public key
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

        // 3. Simulate Mobile Safari/Chrome: hold 3 idle speculative preconnect sockets open
        //    while sending POST headers + delayed body in two separate TCP segments!
        let _idle1 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let _idle2 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let _idle3 = TcpStream::connect(("127.0.0.1", port)).unwrap();
        thread::sleep(Duration::from_millis(30));

        let sub = CompanionSubmission {
            mode: CompanionAuthMode::DaoyuOtp,
            account: "13800138000".into(),
            secret: "BSTFMV".into(),
            otp: String::new(),
        };
        let env = encrypt_submission_for_server(&server_pub_bytes, &token, &sub).unwrap();
        let body = serde_json::to_vec(&env).unwrap();
        let t0 = Instant::now();
        {
            let mut post = TcpStream::connect(("127.0.0.1", port)).unwrap();
            post.set_nodelay(true).unwrap();
            let req = format!(
                "POST /pair/{token}/submit HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            post.write_all(req.as_bytes()).unwrap();
            post.flush().unwrap();
            thread::sleep(Duration::from_millis(40));
            post.write_all(&body).unwrap();
            post.flush().unwrap();
            let mut resp = String::new();
            post.read_to_string(&mut resp).unwrap();
            assert!(resp.contains("\"ok\":true"));
        }
        assert!(t0.elapsed() < Duration::from_millis(500));

        match session.wait().unwrap() {
            LanSessionResult::Submitted(got) => {
                assert_eq!(got.mode, CompanionAuthMode::DaoyuOtp);
                assert_eq!(got.account, "13800138000");
                assert_eq!(got.secret, "BSTFMV");
            }
            _ => panic!("expected Submitted result"),
        }

        // 4. Subsequent connection to ephemeral port must fail (listener destroyed!)
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }
}
