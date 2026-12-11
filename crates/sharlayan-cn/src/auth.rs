//! Native Shengqu CAS (`cas.sdo.com`) HTTPS authentication client for Sharlayan.
//!
//! Supports:
//! 1. Official Daoyu App QR Code scan (`getCodeKey.json` + `codeKeyLogin.json`)
//! 2. Session persistence & per-DataCenter ticket exchange (`ssoLogin.json` / `autoLogin.json`)
//! 3. Companion mobile input modes:
//!    - Daoyu 6-character alphanumeric dynamic password (`staticLogin.json` / `dynamicLogin.json`)
//!    - Account + static password (`staticLogin.json`)
//!    - Daoyu 1-tap push notification (`sendPushMessage.json` + `pushMessageLogin.json`)
//!
//! Security Redline: zero plaintext logging of passwords, tickets, cookies, TGTs, or sndaIDs.

use std::fmt;
use std::io::{Cursor, Read};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use sharlayan_core::config::SavedAuthSession;
use sharlayan_core::region::{mask_account, SensitiveTicket};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::CN_GAME_APP_ID;

const SDO_CAS_BASE: &str = "https://cas.sdo.com";
const SDO_SERVICE_URL: &str = "http://www.sdo.com";
const SDO_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; Trident/7.0; rv:11.0) like Gecko sdologin-Launcher";

/// Returns `true` if a Shengqu CAS error string indicates extra verification / risk-control
/// (e.g. abnormal login location, Geetest captcha, SMS/phone security check, or login protection)
/// that cannot be completed directly via static password login.
pub fn is_cas_risk_control_error(err: &str) -> bool {
    const RISK_KEYWORDS: &[&str] = &[
        "额外安全校验",
        "额外验证",
        "二次验证",
        "登录保护",
        "风控",
        "异地",
        "行为异常",
        "滑块",
        "极验",
        "图形验证码",
        "短信验证",
        "手机验证",
        "安全验证",
    ];
    RISK_KEYWORDS.iter().any(|kw| err.contains(kw))
}

/// Decoded 1-bit QR matrix from SDO's `getCodeKey.json` PNG response.
#[derive(Debug, Clone)]
pub struct QrBitmap {
    pub width: usize,
    pub height: usize,
    /// `true` = dark module, `false` = light module.
    pub modules: Vec<bool>,
}

impl QrBitmap {
    /// Decodes a QR PNG image and downsamples multi-pixel blocks into a compact 1-module-per-cell grid
    /// using the top-left 7-module finder pattern width so terminal output never wraps lines.
    pub fn from_png_bytes(png_bytes: &[u8]) -> Result<Self, String> {
        let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder
            .read_info()
            .map_err(|e| format!("invalid QR PNG header: {e}"))?;
        let mut buf = vec![0u8; reader.output_buffer_size()];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| format!("invalid QR PNG frame: {e}"))?;

        let w = info.width as usize;
        let h = info.height as usize;
        let bytes = &buf[..info.buffer_size()];

        let is_dark_px = |x: usize, y: usize| -> bool {
            match info.color_type {
                png::ColorType::Grayscale => bytes[y * w + x] < 128,
                png::ColorType::GrayscaleAlpha => {
                    let i = (y * w + x) * 2;
                    let luma = bytes[i];
                    let alpha = bytes[i + 1];
                    alpha >= 128 && luma < 128
                }
                png::ColorType::Rgb => {
                    let i = (y * w + x) * 3;
                    let luma = (bytes[i] as u16 + bytes[i + 1] as u16 + bytes[i + 2] as u16) / 3;
                    luma < 128
                }
                png::ColorType::Rgba => {
                    let i = (y * w + x) * 4;
                    let alpha = bytes[i + 3];
                    let luma = (bytes[i] as u16 + bytes[i + 1] as u16 + bytes[i + 2] as u16) / 3;
                    alpha >= 128 && luma < 128
                }
                png::ColorType::Indexed => {
                    // In indexed QR PNGs, index 0 vs 1: compare corner background index!
                    bytes[y * w + x] != bytes[0]
                }
            }
        };

        let mut min_x = w;
        let mut max_x = 0usize;
        let mut min_y = h;
        let mut max_y = 0usize;
        for y in 0..h {
            for x in 0..w {
                if is_dark_px(x, y) {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        if min_x > max_x || min_y > max_y {
            return Err("QR PNG contained no dark modules".to_string());
        }

        // Top-left finder pattern top bar is always 7 dark modules wide.
        let mut run = 0usize;
        for x in min_x..=max_x {
            if is_dark_px(x, min_y) {
                run += 1;
            } else {
                break;
            }
        }
        let bbox_w = max_x - min_x + 1;
        let bbox_h = max_y - min_y + 1;
        let est_pitch = ((run as f64) / 7.0).max(1.0);
        let grid_w = ((bbox_w as f64) / est_pitch).round().max(21.0) as usize;
        let grid_h = ((bbox_h as f64) / est_pitch).round().max(21.0) as usize;

        let step_x = (bbox_w as f64) / (grid_w as f64);
        let step_y = (bbox_h as f64) / (grid_h as f64);

        let mut modules = Vec::with_capacity(grid_w * grid_h);
        for gy in 0..grid_h {
            let py = (min_y as f64 + (gy as f64 + 0.5) * step_y).floor() as usize;
            let py = py.min(h - 1);
            for gx in 0..grid_w {
                let px = (min_x as f64 + (gx as f64 + 0.5) * step_x).floor() as usize;
                let px = px.min(w - 1);
                modules.push(is_dark_px(px, py));
            }
        }

        Ok(Self {
            width: grid_w,
            height: grid_h,
            modules,
        })
    }

    pub fn get(&self, x: isize, y: isize) -> bool {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return false; // White quiet zone outside QR matrix
        }
        self.modules[y as usize * self.width + x as usize]
    }

    /// Renders a high-contrast Unicode half-block QR code suitable for dark or light terminals.
    pub fn render_unicode_halfblock(&self) -> String {
        let quiet = 2isize;
        let mut out = String::new();
        let y_start = -quiet;
        let y_end = self.height as isize + quiet;
        let x_start = -quiet;
        let x_end = self.width as isize + quiet;

        let mut y = y_start;
        while y < y_end {
            out.push_str("  ");
            for x in x_start..x_end {
                // Render white quiet-zone & light modules as solid blocks so dark terminals scan reliably!
                let top_light = !self.get(x, y);
                let bot_light = if y + 1 < y_end {
                    !self.get(x, y + 1)
                } else {
                    false
                };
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
        out
    }
}

/// Active Daoyu QR code challenge (redacted Debug).
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct QrLoginChallenge {
    code_key: String,
    guid: String,
    // The QR image encodes only the public scan challenge (no ticket/session key) and must stay
    // alive for terminal/GUI rendering, so it is deliberately excluded from `Zeroize`.
    #[zeroize(skip)]
    pub bitmap: QrBitmap,
    #[zeroize(skip)]
    pub raw_png: Vec<u8>,
}

impl fmt::Debug for QrLoginChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QrLoginChallenge")
            .field("code_key", &"[REDACTED]")
            .field("qr_size", &(self.bitmap.width, self.bitmap.height))
            .finish()
    }
}

/// Active Daoyu 1-tap Push login challenge.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct PushLoginChallenge {
    push_session_key: String,
    guid: String,
    pub serial_num: String,
    pub account_masked: String,
}

impl fmt::Debug for PushLoginChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushLoginChallenge")
            .field("push_session_key", &"[REDACTED]")
            .field("serial_num", &self.serial_num)
            .field("account_masked", &self.account_masked)
            .finish()
    }
}

/// Polling state for QR or Push login flows.
#[derive(Debug, Clone)]
pub enum LoginPollOutcome {
    WaitingScan,
    ScannedPendingConfirm,
    Expired(String),
    Authenticated {
        ticket: SensitiveTicket,
        session: SavedAuthSession,
    },
}

/// Pre-check status for Daoyu 1-tap Push (`getPushMessageStatus.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushMessageStatus {
    pub can_push: bool,
    pub reason: Option<String>,
}

/// Outcome of submitting a primary static password (`staticLogin.json`).
///
/// Note: interactive secondary SMS/OTP input is intentionally unsupported; accounts triggering
/// extra verification (`nextAction != 0` or risk-control errors) transition directly to the
/// `"无法登录"` guidance screen directing players to Daoyu QR scan or Daoyu 6-digit dynamic code.
#[derive(Debug, Clone)]
pub enum PrimaryCredentialOutcome {
    Authenticated {
        ticket: SensitiveTicket,
        session: SavedAuthSession,
    },
    NeedSecondaryOtp {
        prompt: String,
    },
}

/// Scrubs query strings and sensitive credential parameters (`password=`, `tgt=`, `CASTGC=`,
/// `ticket=`, `autoLoginSessionKey=`, `codeKey=`, `sndaId=`, `inputUserId=`, `pushMsgSessionKey=`,
/// `cdn_key=`) from arbitrary error messages so secrets never leak to UI, LAN frames, or stderr.
pub fn sanitize_http_error_secrets(raw: &str) -> String {
    const SENSITIVE_KEYS: &[&str] = &[
        "password",
        "dynamicpwd",
        "tgt",
        "castgc",
        "ticket",
        "autologinsessionkey",
        "keepluginkey",
        "codekey",
        "sndaid",
        "inputuserid",
        "pushmsgsessionkey",
        "cdn_key",
        "secret",
    ];

    // 1. Strip any `?query` segment attached to `http://` or `https://` URLs.
    let mut url_scrubbed = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(scheme_pos) = rest
        .find("https://")
        .into_iter()
        .chain(rest.find("http://"))
        .min()
    {
        url_scrubbed.push_str(&rest[..scheme_pos]);
        let after_scheme = &rest[scheme_pos..];
        let url_end = after_scheme
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '>' | ';'))
            .unwrap_or(after_scheme.len());
        let url_token = &after_scheme[..url_end];
        if let Some((base, _query)) = url_token.split_once('?') {
            url_scrubbed.push_str(base);
            url_scrubbed.push_str("?[REDACTED]");
        } else {
            url_scrubbed.push_str(url_token);
        }
        rest = &after_scheme[url_end..];
    }
    url_scrubbed.push_str(rest);

    // 2. Defense-in-depth: redact standalone `key=value` sensitive tokens anywhere in the string.
    let lower = url_scrubbed.to_ascii_lowercase();
    let bytes = url_scrubbed.as_bytes();
    let lower_bytes = lower.as_bytes();
    let mut out = String::with_capacity(url_scrubbed.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        let mut matched_key_len = None;
        for &key in SENSITIVE_KEYS {
            let kb = key.as_bytes();
            if idx + kb.len() < lower_bytes.len()
                && &lower_bytes[idx..idx + kb.len()] == kb
                && lower_bytes[idx + kb.len()] == b'='
            {
                let prev_ok = idx == 0
                    || !bytes[idx - 1].is_ascii_alphanumeric() && bytes[idx - 1] != b'_';
                if prev_ok {
                    matched_key_len = Some(kb.len());
                    break;
                }
            }
        }

        if let Some(klen) = matched_key_len {
            out.push_str(&url_scrubbed[idx..idx + klen + 1]);
            out.push_str("[REDACTED]");
            let val_start = idx + klen + 1;
            let mut val_end = val_start;
            while val_end < bytes.len() {
                let c = bytes[val_end] as char;
                if c.is_whitespace() || matches!(c, '&' | ';' | '"' | '\'' | ')' | ']' | ',') {
                    break;
                }
                val_end += 1;
            }
            idx = val_end;
        } else {
            let ch = url_scrubbed[idx..].chars().next().unwrap();
            out.push(ch);
            idx += ch.len_utf8();
        }
    }
    out
}

/// Formats a [`ureq::Error`] without embedding the request URL (which in `ureq 2.x`'s `Display`
/// impl includes full GET query parameters and signed CDN tokens).
pub fn format_redacted_ureq_error(context: &str, err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(code, resp) => {
            format!("{context}: HTTP {code} ({})", resp.status_text())
        }
        ureq::Error::Transport(tr) => match tr.message() {
            Some(msg) if !msg.trim().is_empty() => {
                format!(
                    "{context}: {:?} ({})",
                    tr.kind(),
                    sanitize_http_error_secrets(msg)
                )
            }
            _ => format!("{context}: {:?}", tr.kind()),
        },
    }
}

#[derive(Debug, Deserialize)]
struct CasEnvelope {
    #[serde(default)]
    return_code: i64,
    #[serde(default)]
    error_type: i64,
    #[serde(default)]
    return_message: Option<String>,
    #[serde(rename = "returnMessage", default)]
    return_message_camel: Option<String>,
    #[serde(default)]
    data: serde_json::Value,
}

pub struct SdoCasClient {
    agent: ureq::Agent,
    base_url: String,
}

impl Default for SdoCasClient {
    fn default() -> Self {
        Self::new()
    }
}

impl SdoCasClient {
    pub fn new() -> Self {
        Self::with_base_url(SDO_CAS_BASE)
    }

    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(15))
            .redirects(0)
            .user_agent(SDO_USER_AGENT)
            .build();
        let normalized = base_url.into().trim_end_matches('/').to_string();
        Self {
            agent,
            base_url: normalized,
        }
    }

    fn common_query(area_id: &str) -> String {
        format!(
            "appId={CN_GAME_APP_ID}&areaId={}&productId=2&productVersion=3.1.0&frameType=3&locale=zh_CN&version=21&tag=20&authenSource=2",
            urlencoding::encode(area_id)
        )
    }

    fn fetch_guid(&self, area_id: &str) -> Result<String, String> {
        let url = format!(
            "{}/authen/getGuid.json?generateDynamicKey=1&{}",
            self.base_url,
            Self::common_query(area_id)
        );
        let env = self.get_cas_json(&url, None)?;
        if env.return_code != 0 {
            return Err(format!("CAS getGuid failed (code={})", env.return_code));
        }
        env.data
            .get("guid")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "CAS getGuid returned empty guid".to_string())
    }

    /// Requests a fresh Daoyu App scan QR code (`getCodeKey.json`).
    pub fn request_qr_login(&self, area_id: &str) -> Result<QrLoginChallenge, String> {
        let guid = self.fetch_guid(area_id)?;
        let url = format!(
            "{}/authen/getCodeKey.json?maxsize=145&{}",
            self.base_url,
            Self::common_query(area_id)
        );
        let resp = self
            .agent
            .get(&url)
            .call()
            .map_err(|e| format_redacted_ureq_error("请求叨鱼二维码失败", e))?;

        let mut code_key = String::new();
        for cookie_hdr in resp.all("set-cookie") {
            if let Some(val) = extract_cookie_pair(cookie_hdr, "CODEKEY") {
                code_key = val;
                break;
            }
        }
        if code_key.is_empty() {
            return Err("CAS getCodeKey response did not set CODEKEY".to_string());
        }

        let mut raw_png = Vec::with_capacity(2048);
        resp.into_reader()
            .take(256 * 1024)
            .read_to_end(&mut raw_png)
            .map_err(|e| format!("failed reading QR PNG body: {e}"))?;

        let bitmap = QrBitmap::from_png_bytes(&raw_png)?;
        Ok(QrLoginChallenge {
            code_key,
            guid,
            bitmap,
            raw_png,
        })
    }

    /// Polls `codeKeyLogin.json` once for a Daoyu QR scan result.
    pub fn poll_qr_login(
        &self,
        challenge: &QrLoginChallenge,
        area_id: &str,
    ) -> Result<LoginPollOutcome, String> {
        let url = format!(
            "{}/authen/codeKeyLogin.json?codeKey={}&guid={}&autoLoginFlag=1&autoLoginKeepTime=14&serviceUrl={}&{}",
            self.base_url,
            urlencoding::encode(&challenge.code_key),
            urlencoding::encode(&challenge.guid),
            urlencoding::encode(SDO_SERVICE_URL),
            Self::common_query(area_id)
        );
        let cookie = format!("CODEKEY={}", challenge.code_key);
        let (env, castgc) = self.get_cas_json_with_cookie_capture(&url, Some(&cookie))?;
        self.classify_poll_response(env, castgc, &challenge.guid, area_id, None)
    }

    /// Reuses a saved TGT / autoLoginSessionKey to mint a fresh game ticket for `area_id`.
    pub fn resume_saved_session(
        &self,
        saved: &SavedAuthSession,
        area_id: &str,
    ) -> Result<(SensitiveTicket, SavedAuthSession), String> {
        let guid = if saved.guid.is_empty() {
            self.fetch_guid(area_id)?
        } else {
            saved.guid.clone()
        };

        if !saved.tgt.is_empty() {
            if let Ok(res) = self.exchange_tgt_for_ticket(
                &saved.tgt,
                &guid,
                area_id,
                &saved.account_masked,
                &saved.auto_login_session_key,
            ) {
                return Ok(res);
            }
        }

        if !saved.auto_login_session_key.is_empty() {
            let url = format!(
                "{}/authen/autoLogin.json?autoLoginSessionKey={}&guid={}&serviceUrl={}&{}",
                self.base_url,
                urlencoding::encode(&saved.auto_login_session_key),
                urlencoding::encode(&guid),
                urlencoding::encode(SDO_SERVICE_URL),
                Self::common_query(area_id)
            );
            let cookie = format!("CAS_AUTO_LOGIN={}", saved.auto_login_session_key);
            let (env, castgc) = self.get_cas_json_with_cookie_capture(&url, Some(&cookie))?;
            if env.return_code == 0 {
                return self.finalize_login_success(
                    &env.data,
                    castgc,
                    &guid,
                    area_id,
                    Some(&saved.account_masked),
                );
            }
        }

        Err("已保存的登录会话已过期，请重新扫码或使用手机辅助登录".to_string())
    }

    /// Authenticates using Account + Daoyu App's 6-character alphanumeric dynamic password (`BSTFMV`).
    ///
    /// Per Shengqu's official `login/UIDialog.xml` (`AccountCombox` + `PasswordEdit` "静态密码/动态密码"),
    /// primary Daoyu dynamic-password login submits `(inputUserId, uppercase_code)` to `staticLogin.json`,
    /// chaining `dynamicLogin.json` (`loginType=2`) on the same `guid` if secondary verification is requested.
    pub fn login_with_daoyu_dynamic_code(
        &self,
        account_opt: Option<&str>,
        dynamic_code: &str,
        area_id: &str,
    ) -> Result<(SensitiveTicket, SavedAuthSession), String> {
        let mut normalized_code: String = dynamic_code
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_uppercase();
        if normalized_code.is_empty() {
            return Err("叨鱼动态密码不能为空".to_string());
        }

        let Some(acc) = account_opt.map(str::trim).filter(|s| !s.is_empty()) else {
            normalized_code.zeroize();
            return Err("登录账号不能为空".to_string());
        };

        let guid = match self.fetch_guid(area_id) {
            Ok(g) => g,
            Err(e) => {
                normalized_code.zeroize();
                return Err(e);
            }
        };
        // The query string carries the dynamic code verbatim: scrub the heap copy on drop.
        let static_url = Zeroizing::new(format!(
            "{}/authen/staticLogin.json?encryptFlag=0&inputUserId={}&password={}&guid={}&accountDomain=1&autoLoginFlag=1&autoLoginKeepTime=14&isSupportGeetest=0&keepLoginFlag=1&serviceUrl={}&{}",
            self.base_url,
            urlencoding::encode(acc),
            urlencoding::encode(&normalized_code),
            urlencoding::encode(&guid),
            urlencoding::encode(SDO_SERVICE_URL),
            Self::common_query(area_id)
        ));
        let res = match self.get_cas_json_with_cookie_capture(&static_url, None) {
            Ok((env, castgc)) => {
                if env.return_code == 0 {
                    let next_action = env
                        .data
                        .get("nextAction")
                        .and_then(json_opt_i64)
                        .unwrap_or(0);
                    if next_action == 0 {
                        self.finalize_login_success(&env.data, castgc, &guid, area_id, Some(acc))
                    } else {
                        self.submit_secondary_dynamic_code(
                            &guid,
                            &normalized_code,
                            area_id,
                            Some(acc),
                        )
                    }
                } else {
                    Err(extract_cas_error(&env))
                }
            }
            Err(e) => Err(e),
        };
        normalized_code.zeroize();
        res
    }

    fn submit_secondary_dynamic_code(
        &self,
        guid: &str,
        upper_code: &str,
        area_id: &str,
        account_opt: Option<&str>,
    ) -> Result<(SensitiveTicket, SavedAuthSession), String> {
        let mut url = format!(
            "{}/authen/dynamicLogin.json?encryptFlag=0&guid={}&loginType=2&password={}&keepLoginFlag=1&autoLoginFlag=1&autoLoginKeepTime=14&serviceUrl={}&{}",
            self.base_url,
            urlencoding::encode(guid),
            urlencoding::encode(upper_code),
            urlencoding::encode(SDO_SERVICE_URL),
            Self::common_query(area_id)
        );
        if let Some(acc) = account_opt.map(str::trim).filter(|s| !s.is_empty()) {
            url.push_str("&inputUserId=");
            url.push_str(&urlencoding::encode(acc));
        }
        // The dynamic code appears in the query string; zeroize the heap copy on drop.
        let url = Zeroizing::new(url);

        let (env, castgc) = self.get_cas_json_with_cookie_capture(&url, None)?;
        if env.return_code != 0 {
            return Err(extract_cas_error(&env));
        }
        let next_action = env
            .data
            .get("nextAction")
            .and_then(json_opt_i64)
            .unwrap_or(0);
        if next_action != 0 {
            return Err(format!(
                "叨鱼动态码需额外安全校验 (nextAction={next_action}): {}",
                extract_cas_error(&env)
            ));
        }
        self.finalize_login_success(&env.data, castgc, guid, area_id, account_opt)
    }

    /// Submits primary static password (`staticLogin.json`). If CAS requests extra verification
    /// (`nextAction != 0`), returns [`PrimaryCredentialOutcome::NeedSecondaryOtp`] so the UI
    /// displays the `"无法登录"` guidance screen without collecting SMS OTP.
    pub fn submit_primary_password_step(
        &self,
        account: &str,
        password: &str,
        area_id: &str,
    ) -> Result<PrimaryCredentialOutcome, String> {
        let trimmed_acc = account.trim();
        if trimmed_acc.is_empty() {
            return Err("登录账号不能为空".to_string());
        }
        if password.is_empty() {
            return Err("密码不能为空".to_string());
        }

        let guid = self.fetch_guid(area_id)?;
        // Static passwords travel in the query string; zeroize the heap copy on drop.
        let url = Zeroizing::new(format!(
            "{}/authen/staticLogin.json?encryptFlag=0&inputUserId={}&password={}&guid={}&accountDomain=1&autoLoginFlag=1&autoLoginKeepTime=14&isSupportGeetest=0&keepLoginFlag=1&serviceUrl={}&{}",
            self.base_url,
            urlencoding::encode(trimmed_acc),
            urlencoding::encode(password),
            urlencoding::encode(&guid),
            urlencoding::encode(SDO_SERVICE_URL),
            Self::common_query(area_id)
        ));
        let (env, castgc) = self.get_cas_json_with_cookie_capture(&url, None)?;
        if env.return_code != 0 {
            return Err(extract_cas_error(&env));
        }
        let next_action = env
            .data
            .get("nextAction")
            .and_then(json_opt_i64)
            .unwrap_or(0);
        if next_action != 0 {
            return Ok(PrimaryCredentialOutcome::NeedSecondaryOtp {
                prompt: "服务器要求你进行额外验证。这导致 Sharlayan 无法直接登录到你的通行证。"
                    .to_string(),
            });
        }
        let (ticket, session) =
            self.finalize_login_success(&env.data, castgc, &guid, area_id, Some(trimmed_acc))?;
        Ok(PrimaryCredentialOutcome::Authenticated { ticket, session })
    }

    /// Queries `getPushMessageStatus.json` to check whether the account can receive Daoyu 1-tap Push.
    pub fn get_push_message_status(
        &self,
        account: &str,
        area_id: &str,
    ) -> Result<PushMessageStatus, String> {
        let trimmed = account.trim();
        if trimmed.is_empty() {
            return Err("登录账号不能为空".to_string());
        }
        let url = format!(
            "{}/authen/getPushMessageStatus.json?inputUserId={}&{}",
            self.base_url,
            urlencoding::encode(trimmed),
            Self::common_query(area_id)
        );
        let env = self.get_cas_json(&url, None)?;
        if env.return_code != 0 {
            return Ok(PushMessageStatus {
                can_push: false,
                reason: Some(extract_cas_error(&env)),
            });
        }

        if env.data.get("blackListStatus").and_then(json_opt_i64) == Some(1) {
            return Ok(PushMessageStatus {
                can_push: false,
                reason: Some("该账号当前无法使用一键登录推送".to_string()),
            });
        }
        if env.data.get("appInstallStatus").and_then(json_opt_i64) == Some(0) {
            return Ok(PushMessageStatus {
                can_push: false,
                reason: Some("该账号尚未安装或绑定叨鱼 App".to_string()),
            });
        }
        if env.data.get("pushMessageSwitchStatus").and_then(json_opt_i64) == Some(0) {
            return Ok(PushMessageStatus {
                can_push: false,
                reason: Some("叨鱼 App 一键登录通知开关未开启".to_string()),
            });
        }

        Ok(PushMessageStatus {
            can_push: true,
            reason: None,
        })
    }

    /// Best-effort cancellation of an in-flight Daoyu 1-tap Push challenge (`cancelPushMessage.json`).
    pub fn cancel_daoyu_push(&self, challenge: &PushLoginChallenge, area_id: &str) {
        let url = format!(
            "{}/authen/cancelPushMessage.json?pushMsgSessionKey={}&guid={}&{}",
            self.base_url,
            urlencoding::encode(&challenge.push_session_key),
            urlencoding::encode(&challenge.guid),
            Self::common_query(area_id)
        );
        let cookie = format!("CAS_PUSHMSG_SESSIONKEY={}", challenge.push_session_key);
        let _ = self.get_cas_json(&url, Some(&cookie));
    }

    /// Initiates a Daoyu 1-tap Push notification (`sendPushMessage.json`).
    pub fn request_daoyu_push(
        &self,
        account: &str,
        area_id: &str,
    ) -> Result<PushLoginChallenge, String> {
        let trimmed = account.trim();
        if trimmed.is_empty() {
            return Err("登录账号不能为空".to_string());
        }
        let guid = self.fetch_guid(area_id)?;
        let url = format!(
            "{}/authen/sendPushMessage.json?inputUserId={}&{}",
            self.base_url,
            urlencoding::encode(trimmed),
            Self::common_query(area_id)
        );
        let env = self.get_cas_json(&url, None)?;
        if env.return_code != 0 {
            return Err(extract_cas_error(&env));
        }
        let session_key = env
            .data
            .get("pushMsgSessionKey")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "CAS sendPushMessage missing pushMsgSessionKey".to_string())?
            .to_string();
        let serial_num = env
            .data
            .get("pushMsgSerialNum")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        Ok(PushLoginChallenge {
            push_session_key: session_key,
            guid,
            serial_num,
            account_masked: mask_account(account),
        })
    }

    /// Polls `pushMessageLogin.json` once for user confirmation on Daoyu App.
    pub fn poll_daoyu_push(
        &self,
        challenge: &PushLoginChallenge,
        area_id: &str,
    ) -> Result<LoginPollOutcome, String> {
        let url = format!(
            "{}/authen/pushMessageLogin.json?pushMsgSessionKey={}&guid={}&autoLoginFlag=1&autoLoginKeepTime=14&serviceUrl={}&{}",
            self.base_url,
            urlencoding::encode(&challenge.push_session_key),
            urlencoding::encode(&challenge.guid),
            urlencoding::encode(SDO_SERVICE_URL),
            Self::common_query(area_id)
        );
        let cookie = format!("CAS_PUSHMSG_SESSIONKEY={}", challenge.push_session_key);
        let (env, castgc) = self.get_cas_json_with_cookie_capture(&url, Some(&cookie))?;
        self.classify_poll_response(
            env,
            castgc,
            &challenge.guid,
            area_id,
            Some(&challenge.account_masked),
        )
    }

    fn classify_poll_response(
        &self,
        env: CasEnvelope,
        castgc: Option<String>,
        guid: &str,
        area_id: &str,
        account_hint: Option<&str>,
    ) -> Result<LoginPollOutcome, String> {
        let next_action = env
            .data
            .get("nextAction")
            .and_then(json_opt_i64)
            .unwrap_or(0);
        let is_scanned = env
            .data
            .get("isScanned")
            .and_then(json_opt_i64)
            .unwrap_or(0);

        if env.return_code == 0 {
            let has_nonempty_ticket = env
                .data
                .get("ticket")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty())
                && !json_string_or_int(env.data.get("sndaId")).trim().is_empty();
            let has_nonempty_tgt = env
                .data
                .get("tgt")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty());
            let has_castgc = castgc.as_ref().is_some_and(|c| !c.trim().is_empty());
            let has_terminal_creds = has_nonempty_ticket || has_nonempty_tgt || has_castgc;

            // Never discard a single-use ticket or CASTGC cookie if CAS returns it alongside `nextAction == 0` or `210`.
            if has_terminal_creds && (next_action == 0 || next_action == 210) {
                let (ticket, session) =
                    self.finalize_login_success(&env.data, castgc, guid, area_id, account_hint)?;
                return Ok(LoginPollOutcome::Authenticated { ticket, session });
            }
            if next_action == 210 || (next_action == 0 && is_scanned == 1) {
                return Ok(LoginPollOutcome::ScannedPendingConfirm);
            }
            if next_action != 0 {
                return Err(format!(
                    "扫码或推送登录需额外安全校验 (nextAction={next_action}): {}",
                    extract_cas_error(&env)
                ));
            }
            let (ticket, session) =
                self.finalize_login_success(&env.data, castgc, guid, area_id, account_hint)?;
            return Ok(LoginPollOutcome::Authenticated { ticket, session });
        }

        let fail_reason = env
            .data
            .get("failReason")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        // Waiting for scan / confirmation codes in Shengqu CAS
        if matches!(
            env.return_code,
            -10515805 | -10516808 | -14001701 | -14001702 | -14001708
        ) || fail_reason.contains("未扫描")
            || fail_reason.contains("等待")
            || fail_reason.contains("未确认")
        {
            if is_scanned == 1 || fail_reason.contains("确认") {
                return Ok(LoginPollOutcome::ScannedPendingConfirm);
            }
            return Ok(LoginPollOutcome::WaitingScan);
        }

        if env.return_code == -10515806
            || fail_reason.contains("过期")
            || fail_reason.contains("失效")
            || fail_reason.contains("取消")
        {
            return Ok(LoginPollOutcome::Expired(extract_cas_error(&env)));
        }

        Err(extract_cas_error(&env))
    }

    fn finalize_login_success(
        &self,
        data: &serde_json::Value,
        castgc_cookie: Option<String>,
        guid: &str,
        area_id: &str,
        account_hint: Option<&str>,
    ) -> Result<(SensitiveTicket, SavedAuthSession), String> {
        let tgt = data
            .get("tgt")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or(castgc_cookie)
            .unwrap_or_default();

        let auto_key = data
            .get("autoLoginSessionKey")
            .or_else(|| data.get("keepLoginKey"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let raw_account = data
            .get("displayAccount")
            .or_else(|| data.get("inputUserId"))
            .or_else(|| data.get("mobileMask"))
            .or_else(|| data.get("ptMask"))
            .and_then(|v| v.as_str())
            .or(account_hint)
            .unwrap_or("");
        let account_masked = mask_account(raw_account);

        let direct_ticket = data
            .get("ticket")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let direct_snda_id = json_string_or_int(data.get("sndaId"));

        if !direct_ticket.is_empty() && !direct_snda_id.is_empty() {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let session = SavedAuthSession {
                tgt,
                auto_login_session_key: auto_key,
                guid: guid.to_string(),
                account_masked: account_masked.clone(),
                updated_unix_sec: now,
            };
            let ticket = SensitiveTicket::new(
                direct_ticket,
                direct_snda_id,
                area_id.to_string(),
                account_masked,
            );
            return Ok((ticket, session));
        }

        if !tgt.is_empty() {
            return self.exchange_tgt_for_ticket(&tgt, guid, area_id, &account_masked, &auto_key);
        }

        Err("CAS login succeeded without returning ticket or TGT".to_string())
    }

    fn exchange_tgt_for_ticket(
        &self,
        tgt: &str,
        guid: &str,
        area_id: &str,
        account_masked: &str,
        auto_login_session_key: &str,
    ) -> Result<(SensitiveTicket, SavedAuthSession), String> {
        let cookie = format!("CASTGC={tgt}");
        let sso_url = format!(
            "{}/authen/ssoLogin.json?tgt={}&guid={}&serviceUrl={}&{}",
            self.base_url,
            urlencoding::encode(tgt),
            urlencoding::encode(guid),
            urlencoding::encode(SDO_SERVICE_URL),
            Self::common_query(area_id)
        );

        let env = self.get_cas_json(&sso_url, Some(&cookie))?;
        if env.return_code == 0 {
            let tk = env
                .data
                .get("ticket")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let snda = json_string_or_int(env.data.get("sndaId"));
            if !tk.is_empty() && !snda.is_empty() {
                let updated_tgt = env
                    .data
                    .get("tgt")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(tgt)
                    .to_string();
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let session = SavedAuthSession {
                    tgt: updated_tgt,
                    auto_login_session_key: auto_login_session_key.to_string(),
                    guid: guid.to_string(),
                    account_masked: account_masked.to_string(),
                    updated_unix_sec: now,
                };
                let sensitive =
                    SensitiveTicket::new(tk, snda, area_id.to_string(), account_masked.to_string());
                return Ok((sensitive, session));
            }
        }

        Err(format!("CAS ssoLogin ticket exchange failed: {}", extract_cas_error(&env)))
    }

    fn get_cas_json(&self, url: &str, extra_cookie: Option<&str>) -> Result<CasEnvelope, String> {
        self.get_cas_json_with_cookie_capture(url, extra_cookie)
            .map(|(env, _)| env)
    }

    fn get_cas_json_with_cookie_capture(
        &self,
        url: &str,
        extra_cookie: Option<&str>,
    ) -> Result<(CasEnvelope, Option<String>), String> {
        let mut req = self.agent.get(url);
        if let Some(c) = extra_cookie {
            req = req.set("Cookie", c);
        }
        let resp = req
            .call()
            .map_err(|e| format_redacted_ureq_error("CAS 认证请求失败", e))?;

        let mut castgc = None;
        for hdr in resp.all("set-cookie") {
            if let Some(val) = extract_cookie_pair(hdr, "CASTGC") {
                if !val.is_empty() {
                    castgc = Some(val);
                    break;
                }
            }
        }

        const MAX_CAS_JSON_BYTES: u64 = 512 * 1024;
        let mut raw_bytes = Vec::with_capacity(4 * 1024);
        resp.into_reader()
            .take(MAX_CAS_JSON_BYTES + 1)
            .read_to_end(&mut raw_bytes)
            .map_err(|e| sanitize_http_error_secrets(&format!("读取 CAS 响应失败: {e}")))?;
        if raw_bytes.len() as u64 > MAX_CAS_JSON_BYTES {
            raw_bytes.zeroize();
            return Err("CAS 响应超过 512 KiB 安全上限".to_string());
        }
        let mut raw = match String::from_utf8(raw_bytes) {
            Ok(s) => s,
            Err(e) => {
                let mut b = e.into_bytes();
                b.zeroize();
                return Err("CAS 响应包含无效 UTF-8".to_string());
            }
        };
        let json_slice = strip_jsonp(&raw);
        let parsed_res: Result<CasEnvelope, String> = serde_json::from_str(json_slice)
            .map_err(|e| format!("解析 CAS 响应 JSON 失败: {e}"));
        raw.zeroize();
        let parsed = parsed_res?;
        Ok((parsed, castgc))
    }
}

fn strip_jsonp(s: &str) -> &str {
    let t = s.trim();
    if t.starts_with('{') {
        return t;
    }
    if let (Some(l), Some(r)) = (t.find('('), t.rfind(')')) {
        if l < r {
            return t[l + 1..r].trim();
        }
    }
    t
}

fn extract_cookie_pair(set_cookie_hdr: &str, cookie_name: &str) -> Option<String> {
    let first = set_cookie_hdr.split(';').next()?.trim();
    let (k, v) = first.split_once('=')?;
    if k.trim().eq_ignore_ascii_case(cookie_name) {
        Some(v.trim().to_string())
    } else {
        None
    }
}

fn json_string_or_int(val: Option<&serde_json::Value>) -> String {
    match val {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn json_opt_i64(val: &serde_json::Value) -> Option<i64> {
    val.as_i64()
        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn redact_inline_pii_tokens(input: &str) -> String {
    let scrubbed = sanitize_http_error_secrets(input);
    let mut out = String::with_capacity(scrubbed.len());
    for (idx, tok) in scrubbed.split_inclusive(char::is_whitespace).enumerate() {
        let _ = idx;
        let trimmed = tok.trim_end();
        let ws = &tok[trimmed.len()..];
        let core = trimmed.trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | ',' | ';' | ':' | '：' | '，'
            )
        });
        let is_cn_phone = core.len() == 11
            && core.starts_with('1')
            && core.as_bytes().get(1).is_some_and(|b| (b'3'..=b'9').contains(b))
            && core.bytes().all(|b| b.is_ascii_digit());
        let is_email = core.contains('@')
            && !core.starts_with('@')
            && !core.ends_with('@')
            && core.split('@').count() == 2;
        if (is_cn_phone || is_email) && !core.is_empty() {
            let masked = mask_account(core);
            out.push_str(&trimmed.replacen(core, &masked, 1));
            out.push_str(ws);
        } else {
            out.push_str(tok);
        }
    }
    out
}

fn extract_cas_error(env: &CasEnvelope) -> String {
    let raw_reason = env
        .data
        .get("failReason")
        .or_else(|| env.data.get("return_message"))
        .or_else(|| env.data.get("returnMessage"))
        .or_else(|| env.data.get("message"))
        .or_else(|| env.data.get("errorMsg"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            env.return_message
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            env.return_message_camel
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("未知认证错误");
    let safe_reason = redact_inline_pii_tokens(raw_reason);
    format!(
        "{safe_reason} (code={}, type={})",
        env.return_code, env.error_type
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_jsonp_and_extracts_cookie_headers_cleanly() {
        assert_eq!(
            strip_jsonp("codeKeyLogin_JSONPMethod({\"return_code\":0,\"data\":{}})"),
            "{\"return_code\":0,\"data\":{}}"
        );
        assert_eq!(
            extract_cookie_pair("CODEKEY=abcdef123456; Domain=cas.sdo.com; Path=/", "CODEKEY"),
            Some("abcdef123456".to_string())
        );
    }

    #[test]
    fn decodes_1bit_packed_qr_png_without_panicking() {
        // Encode a 1-bit grayscale 28x28 synthetic QR finder pattern (4px per module -> 7*4=28px)
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, 28, 28);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::One);
            let mut writer = enc.write_header().unwrap();
            // 28 bits per row -> 4 bytes per row; 0 = black, 1 = white
            let mut data = vec![0xFFu8; 4 * 28];
            for y in 0..4 {
                // Top 4 rows all black across 28 pixels (top bar of 7-module finder)
                data[y * 4] = 0x00;
                data[y * 4 + 1] = 0x00;
                data[y * 4 + 2] = 0x00;
                data[y * 4 + 3] = 0x0F;
            }
            for y in 24..28 {
                data[y * 4] = 0x00;
            }
            writer.write_image_data(&data).unwrap();
        }
        let bmp = QrBitmap::from_png_bytes(&png_bytes).unwrap();
        assert!(bmp.width >= 7 && bmp.height >= 7);
        let rendered = bmp.render_unicode_halfblock();
        assert!(!rendered.is_empty());
    }

    #[test]
    fn cas_http_status_and_transport_errors_never_leak_passwords_tgt_or_account_query() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        const PW_SENTINEL: &str = "SENTINEL_PW_991_TOPSECRET";
        const TGT_SENTINEL: &str = "SENTINEL_TGT_992_LONGTERM";
        const AUTO_SENTINEL: &str = "SENTINEL_AUTO_993_KEEPKEY";
        const USER_SENTINEL: &str = "SENTINEL_USER_994_PII";

        // 1. Direct string sanitizer defense-in-depth check
        let raw_leak = format!(
            "https://cas.sdo.com/authen/staticLogin.json?inputUserId={USER_SENTINEL}&password={PW_SENTINEL}: status code 500 (tgt={TGT_SENTINEL}&autoLoginSessionKey={AUTO_SENTINEL})"
        );
        let scrubbed = sanitize_http_error_secrets(&raw_leak);
        for s in [PW_SENTINEL, TGT_SENTINEL, AUTO_SENTINEL, USER_SENTINEL] {
            assert!(
                !scrubbed.contains(s),
                "sanitizer leaked secret `{s}` in `{scrubbed}`"
            );
        }

        // 2. End-to-end ureq::Error::Status(500) & Transport check against local Mock CAS server
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_handle = thread::spawn(move || {
            for idx in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req_buf = [0u8; 2048];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                if req_str.contains("getGuid.json") {
                    let body = r#"{"return_code":0,"data":{"guid":"mock_guid_001"}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else if idx == 1 {
                    // Force `ureq::Error::Status(502, ...)` on `staticLogin.json?password=SENTINEL...`
                    let body = "Bad Gateway";
                    let resp = format!(
                        "HTTP/1.1 502 Bad Gateway\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    // Abrupt EOF before HTTP status line -> forces `ureq::Error::Transport` on `ssoLogin.json?tgt=SENTINEL...`
                    drop(stream);
                }
            }
        });

        let cas = SdoCasClient::with_base_url(format!("http://{addr}"));
        let pw_err = cas
            .submit_primary_password_step(USER_SENTINEL, PW_SENTINEL, "8")
            .expect_err("502 on staticLogin must fail");
        for s in [PW_SENTINEL, USER_SENTINEL] {
            assert!(
                !pw_err.contains(s),
                "CAS HTTP 502 error leaked `{s}`: {pw_err}"
            );
        }

        let saved = SavedAuthSession {
            tgt: TGT_SENTINEL.to_string(),
            auto_login_session_key: AUTO_SENTINEL.to_string(),
            guid: "mock_guid_001".to_string(),
            account_masked: "SEN***PII".to_string(),
            updated_unix_sec: 1,
        };
        // Next request (`ssoLogin.json`) drops TCP; `autoLogin.json` fails connect because server exits
        let resume_err = cas
            .resume_saved_session(&saved, "8")
            .expect_err("dropped CAS connection must fail");
        for s in [TGT_SENTINEL, AUTO_SENTINEL] {
            assert!(
                !resume_err.contains(s),
                "CAS transport error leaked `{s}`: {resume_err}"
            );
        }

        server_handle.join().unwrap();
    }

    #[test]
    fn mock_cas_covers_qr_polling_210_edge_cases_push_lifecycle_session_resume_and_pii_redaction() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        use std::thread;

        let mut qr_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut qr_png, 28, 28);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::One);
            let mut writer = enc.write_header().unwrap();
            let mut data = vec![0xFFu8; 4 * 28];
            for y in 0..4 {
                data[y * 4] = 0x00;
                data[y * 4 + 1] = 0x00;
                data[y * 4 + 2] = 0x00;
                data[y * 4 + 3] = 0x0F;
            }
            writer.write_image_data(&data).unwrap();
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let qr_poll_step = Arc::new(AtomicUsize::new(0));
        let qr_poll_step_bg = Arc::clone(&qr_poll_step);
        let cancel_hits = Arc::new(AtomicUsize::new(0));
        let cancel_hits_bg = Arc::clone(&cancel_hits);

        let srv = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");

                let write_json = |s: &mut std::net::TcpStream, body: &str, extra_hdr: &str| {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{extra_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                };

                if first_line.contains("getGuid.json") {
                    write_json(
                        &mut stream,
                        r#"{"return_code":0,"data":{"guid":"guid_qa_777"}}"#,
                        "",
                    );
                } else if first_line.contains("getCodeKey.json") {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nSet-Cookie: CODEKEY=ck_mock_123; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        qr_png.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&qr_png);
                } else if first_line.contains("codeKeyLogin.json") {
                    match qr_poll_step_bg.fetch_add(1, Ordering::SeqCst) {
                        0 => write_json(
                            &mut stream,
                            r#"{"return_code":-10515805,"data":{"failReason":"二维码未扫描"}}"#,
                            "",
                        ),
                        1 => write_json(
                            &mut stream,
                            r#"{"return_code":0,"data":{"isScanned":"1","nextAction":"0","ticket":"","tgt":""}}"#,
                            "",
                        ),
                        2 => write_json(
                            &mut stream,
                            r#"{"return_code":0,"data":{"isScanned":1,"nextAction":"210"}}"#,
                            "",
                        ),
                        _ => write_json(
                            &mut stream,
                            r#"{"return_code":0,"data":{"isScanned":1,"nextAction":210,"autoLoginSessionKey":"auto_qr_1","mobileMask":"13812345678"}}"#,
                            "Set-Cookie: CASTGC=tgt_from_210; Path=/\r\n",
                        ),
                    }
                } else if first_line.contains("ssoLogin.json") {
                    if first_line.contains("tgt=tgt_from_210") {
                        write_json(
                            &mut stream,
                            r#"{"return_code":0,"data":{"ticket":"ST-QR-210-OK","sndaId":10008888}}"#,
                            "",
                        );
                    } else {
                        write_json(
                            &mut stream,
                            r#"{"return_code":-10515001,"return_message":"TGT expired for 13812345678"}"#,
                            "",
                        );
                    }
                } else if first_line.contains("autoLogin.json") {
                    write_json(
                        &mut stream,
                        r#"{"return_code":0,"data":{"ticket":"ST-AUTO-RESUMED","sndaId":"10008888","tgt":"tgt_refreshed_2","autoLoginSessionKey":"auto_qr_2"}}"#,
                        "",
                    );
                } else if first_line.contains("getPushMessageStatus.json") {
                    write_json(
                        &mut stream,
                        r#"{"return_code":0,"data":{"blackListStatus":"0","appInstallStatus":"1","pushMessageSwitchStatus":"1"}}"#,
                        "",
                    );
                } else if first_line.contains("sendPushMessage.json") {
                    write_json(
                        &mut stream,
                        r#"{"return_code":0,"data":{"pushMsgSessionKey":"psk_999","pushMsgSerialNum":"86"}}"#,
                        "",
                    );
                } else if first_line.contains("pushMessageLogin.json") {
                    write_json(
                        &mut stream,
                        r#"{"return_code":0,"data":{"nextAction":0,"ticket":"ST-PUSH-OK","sndaId":"10009999","tgt":"tgt_push_1"}}"#,
                        "",
                    );
                } else if first_line.contains("cancelPushMessage.json") {
                    cancel_hits_bg.fetch_add(1, Ordering::SeqCst);
                    write_json(&mut stream, r#"{"return_code":0,"data":{}}"#, "");
                } else if first_line.contains("staticLogin.json") {
                    write_json(
                        &mut stream,
                        r#"{"return_code":-1024,"error_type":3,"returnMessage":"账号 13987654321 或 alice@example.com 密码错误"}"#,
                        "",
                    );
                }
            }
        });

        let cas = SdoCasClient::with_base_url(format!("http://{addr}"));

        // 0. Dynamic code without account fails closed locally without network hit
        assert!(cas
            .login_with_daoyu_dynamic_code(None, "BSTFMV", "1")
            .is_err());
        assert!(cas
            .login_with_daoyu_dynamic_code(Some("   "), "BSTFMV", "1")
            .is_err());

        // 1. Full QR login state machine (including empty-string ticket + 210 carrying CASTGC)
        let qr = cas.request_qr_login("1").unwrap();
        assert!(format!("{qr:?}").contains("[REDACTED]"));
        assert!(matches!(
            cas.poll_qr_login(&qr, "1").unwrap(),
            LoginPollOutcome::WaitingScan
        ));
        assert!(matches!(
            cas.poll_qr_login(&qr, "1").unwrap(),
            LoginPollOutcome::ScannedPendingConfirm
        ));
        assert!(matches!(
            cas.poll_qr_login(&qr, "1").unwrap(),
            LoginPollOutcome::ScannedPendingConfirm
        ));
        match cas.poll_qr_login(&qr, "1").unwrap() {
            LoginPollOutcome::Authenticated { ticket, session } => {
                assert_eq!(ticket.ticket(), "ST-QR-210-OK");
                assert_eq!(ticket.snda_id(), "10008888");
                assert_eq!(session.account_masked, "138****678");
            }
            other => panic!("expected Authenticated on 210+CASTGC, got {other:?}"),
        }

        // 2. Saved session resume falls back from expired TGT (`ssoLogin`) -> `autoLogin.json`
        let stale_sess = SavedAuthSession {
            tgt: "tgt_stale_expired".to_string(),
            auto_login_session_key: "auto_valid_key".to_string(),
            guid: "guid_qa_777".to_string(),
            account_masked: "138****678".to_string(),
            updated_unix_sec: 100,
        };
        let (resumed_tk, resumed_sess) = cas.resume_saved_session(&stale_sess, "6").unwrap();
        assert_eq!(resumed_tk.ticket(), "ST-AUTO-RESUMED");
        assert_eq!(resumed_sess.tgt, "tgt_refreshed_2");

        // 3. Daoyu 1-tap Push status + request + poll + cancel
        let push_st = cas.get_push_message_status("13812345678", "1").unwrap();
        assert!(push_st.can_push);
        let push_ch = cas.request_daoyu_push("13812345678", "1").unwrap();
        assert_eq!(push_ch.serial_num, "86");
        assert!(format!("{push_ch:?}").contains("[REDACTED]"));
        match cas.poll_daoyu_push(&push_ch, "1").unwrap() {
            LoginPollOutcome::Authenticated { ticket, .. } => {
                assert_eq!(ticket.ticket(), "ST-PUSH-OK");
            }
            other => panic!("expected push Authenticated, got {other:?}"),
        }
        cas.cancel_daoyu_push(&push_ch, "1");
        assert_eq!(cancel_hits.load(Ordering::SeqCst), 1);

        // 4. Error extraction redacts echoed phone numbers and email addresses
        let err_msg = cas
            .submit_primary_password_step("13987654321", "wrong_pw", "1")
            .unwrap_err();
        assert!(!err_msg.contains("13987654321"), "leaked phone in `{err_msg}`");
        assert!(
            !err_msg.contains("alice@example.com"),
            "leaked email in `{err_msg}`"
        );
        assert!(err_msg.contains("139****321"));

        stop.store(true, Ordering::Relaxed);
        srv.join().unwrap();
    }
}
