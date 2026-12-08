//! Native Shengqu CAS (`cas.sdo.com`) HTTPS authentication client for Sharlayan.
//!
//! Supports:
//! 1. Official Daoyu App QR Code scan (`getCodeKey.json` + `codeKeyLogin.json`)
//! 2. Session persistence & per-DataCenter ticket exchange (`ssoLogin.json` / `autoLogin.json`)
//! 3. Companion mobile input modes:
//!    - Daoyu 8-digit dynamic OTP (`dynamicLogin.json`)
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
use zeroize::{Zeroize, ZeroizeOnDrop};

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

/// Stateful context held in memory when `staticLogin.json` requests secondary Daoyu OTP (`nextAction != 0`).
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct PendingSecondaryOtp {
    guid: String,
    account: String,
    area_id: String,
}

impl fmt::Debug for PendingSecondaryOtp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingSecondaryOtp")
            .field("guid", &"[REDACTED]")
            .field("account_masked", &mask_account(&self.account))
            .field("area_id", &self.area_id)
            .finish()
    }
}

/// Outcome of submitting a primary static password (`staticLogin.json`).
pub enum PrimaryCredentialOutcome {
    Authenticated {
        ticket: SensitiveTicket,
        session: SavedAuthSession,
    },
    NeedSecondaryOtp {
        pending: PendingSecondaryOtp,
        prompt: String,
    },
}

#[derive(Debug, Deserialize)]
struct CasEnvelope {
    #[serde(default)]
    return_code: i64,
    #[serde(default)]
    error_type: i64,
    #[serde(default)]
    data: serde_json::Value,
}

pub struct SdoCasClient {
    agent: ureq::Agent,
}

impl Default for SdoCasClient {
    fn default() -> Self {
        Self::new()
    }
}

impl SdoCasClient {
    pub fn new() -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(15))
            .user_agent(SDO_USER_AGENT)
            .build();
        Self { agent }
    }

    fn common_query(area_id: &str) -> String {
        format!(
            "appId={CN_GAME_APP_ID}&areaId={}&productId=2&productVersion=3.1.0&frameType=3&locale=zh_CN&version=21&tag=20&authenSource=2",
            urlencoding::encode(area_id)
        )
    }

    fn fetch_guid(&self, area_id: &str) -> Result<String, String> {
        let url = format!(
            "{SDO_CAS_BASE}/authen/getGuid.json?generateDynamicKey=1&{}",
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
            "{SDO_CAS_BASE}/authen/getCodeKey.json?maxsize=145&{}",
            Self::common_query(area_id)
        );
        let resp = self
            .agent
            .get(&url)
            .call()
            .map_err(|e| format!("failed to request Daoyu QR code: {e}"))?;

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
            "{SDO_CAS_BASE}/authen/codeKeyLogin.json?codeKey={}&guid={}&autoLoginFlag=1&autoLoginKeepTime=14&serviceUrl={}&{}",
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
            if let Ok(res) =
                self.exchange_tgt_for_ticket(&saved.tgt, &guid, area_id, &saved.account_masked, &saved.auto_login_session_key)
            {
                return Ok(res);
            }
        }

        if !saved.auto_login_session_key.is_empty() {
            let url = format!(
                "{SDO_CAS_BASE}/authen/autoLogin.json?autoLoginSessionKey={}&guid={}&serviceUrl={}&{}",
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

        let guid = self.fetch_guid(area_id)?;
        let res = if let Some(acc) = account_opt.map(str::trim).filter(|s| !s.is_empty()) {
            let static_url = format!(
                "{SDO_CAS_BASE}/authen/staticLogin.json?encryptFlag=0&inputUserId={}&password={}&guid={}&accountDomain=1&autoLoginFlag=1&autoLoginKeepTime=14&isSupportGeetest=0&keepLoginFlag=1&serviceUrl={}&{}",
                urlencoding::encode(acc),
                urlencoding::encode(&normalized_code),
                urlencoding::encode(&guid),
                urlencoding::encode(SDO_SERVICE_URL),
                Self::common_query(area_id)
            );
            let (env, castgc) = self.get_cas_json_with_cookie_capture(&static_url, None)?;
            if env.return_code == 0 {
                let next_action = env
                    .data
                    .get("nextAction")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                if next_action == 0 {
                    self.finalize_login_success(&env.data, castgc, &guid, area_id, Some(acc))
                } else {
                    self.submit_secondary_dynamic_code(&guid, &normalized_code, area_id, Some(acc))
                }
            } else {
                Err(extract_cas_error(&env))
            }
        } else {
            self.submit_secondary_dynamic_code(&guid, &normalized_code, area_id, None)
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
            "{SDO_CAS_BASE}/authen/dynamicLogin.json?encryptFlag=0&guid={}&loginType=2&password={}&keepLoginFlag=1&autoLoginFlag=1&autoLoginKeepTime=14&serviceUrl={}&{}",
            urlencoding::encode(guid),
            urlencoding::encode(upper_code),
            urlencoding::encode(SDO_SERVICE_URL),
            Self::common_query(area_id)
        );
        if let Some(acc) = account_opt.map(str::trim).filter(|s| !s.is_empty()) {
            url.push_str("&inputUserId=");
            url.push_str(&urlencoding::encode(acc));
        }

        let (env, castgc) = self.get_cas_json_with_cookie_capture(&url, None)?;
        if env.return_code != 0 {
            return Err(extract_cas_error(&env));
        }
        let next_action = env.data.get("nextAction").and_then(|v| v.as_i64()).unwrap_or(0);
        if next_action != 0 {
            return Err(format!(
                "叨鱼动态码需额外安全校验 (nextAction={next_action}): {}",
                extract_cas_error(&env)
            ));
        }
        self.finalize_login_success(&env.data, castgc, guid, area_id, account_opt)
    }

    /// Authenticates using account + static password (`staticLogin.json`), with optional secondary Daoyu OTP.
    pub fn login_with_static_password(
        &self,
        account: &str,
        password: &str,
        optional_otp: Option<&str>,
        area_id: &str,
    ) -> Result<(SensitiveTicket, SavedAuthSession), String> {
        let guid = self.fetch_guid(area_id)?;
        let url = format!(
            "{SDO_CAS_BASE}/authen/staticLogin.json?encryptFlag=0&inputUserId={}&password={}&guid={}&accountDomain=1&autoLoginFlag=1&autoLoginKeepTime=14&isSupportGeetest=0&keepLoginFlag=1&serviceUrl={}&{}",
            urlencoding::encode(account.trim()),
            urlencoding::encode(password),
            urlencoding::encode(&guid),
            urlencoding::encode(SDO_SERVICE_URL),
            Self::common_query(area_id)
        );
        let (env, castgc) = self.get_cas_json_with_cookie_capture(&url, None)?;
        if env.return_code != 0 {
            return Err(extract_cas_error(&env));
        }
        let next_action = env.data.get("nextAction").and_then(|v| v.as_i64()).unwrap_or(0);
        if next_action != 0 {
            if let Some(otp_raw) = optional_otp {
                let mut upper_otp: String = otp_raw
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>()
                    .to_uppercase();
                if !upper_otp.is_empty() {
                    let res = self.submit_secondary_dynamic_code(
                        &guid,
                        &upper_otp,
                        area_id,
                        Some(account),
                    );
                    upper_otp.zeroize();
                    return res;
                }
            }
            return Err(format!(
                "当前账号开启了登录保护需二次验证 (nextAction={next_action}，请直接使用【叨鱼动态码】、【叨鱼推送】或在密码页一并填写动态码): {}",
                extract_cas_error(&env)
            ));
        }
        self.finalize_login_success(&env.data, castgc, &guid, area_id, Some(account))
    }

    /// Submits primary static password and preserves `guid` if CAS requests secondary Daoyu OTP (`nextAction != 0`).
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
        let url = format!(
            "{SDO_CAS_BASE}/authen/staticLogin.json?encryptFlag=0&inputUserId={}&password={}&guid={}&accountDomain=1&autoLoginFlag=1&autoLoginKeepTime=14&isSupportGeetest=0&keepLoginFlag=1&serviceUrl={}&{}",
            urlencoding::encode(trimmed_acc),
            urlencoding::encode(password),
            urlencoding::encode(&guid),
            urlencoding::encode(SDO_SERVICE_URL),
            Self::common_query(area_id)
        );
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
                pending: PendingSecondaryOtp {
                    guid,
                    account: trimmed_acc.to_string(),
                    area_id: area_id.to_string(),
                },
                prompt: "该账号已开启登录保护，请输入叨鱼 6 位动态密码完成验证".to_string(),
            });
        }
        let (ticket, session) =
            self.finalize_login_success(&env.data, castgc, &guid, area_id, Some(trimmed_acc))?;
        Ok(PrimaryCredentialOutcome::Authenticated { ticket, session })
    }

    /// Completes secondary 6-character Daoyu OTP verification on an existing `PendingSecondaryOtp` session.
    pub fn complete_secondary_otp_step(
        &self,
        pending: &PendingSecondaryOtp,
        otp_code: &str,
    ) -> Result<(SensitiveTicket, SavedAuthSession), String> {
        let mut upper_otp: String = otp_code
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_uppercase();
        if upper_otp.is_empty() {
            return Err("叨鱼动态密码不能为空".to_string());
        }
        let res = self.submit_secondary_dynamic_code(
            &pending.guid,
            &upper_otp,
            &pending.area_id,
            Some(&pending.account),
        );
        upper_otp.zeroize();
        res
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
            "{SDO_CAS_BASE}/authen/getPushMessageStatus.json?inputUserId={}&{}",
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
            "{SDO_CAS_BASE}/authen/cancelPushMessage.json?pushMsgSessionKey={}&guid={}&{}",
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
        let guid = self.fetch_guid(area_id)?;
        let url = format!(
            "{SDO_CAS_BASE}/authen/sendPushMessage.json?inputUserId={}&{}",
            urlencoding::encode(account.trim()),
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
            "{SDO_CAS_BASE}/authen/pushMessageLogin.json?pushMsgSessionKey={}&guid={}&autoLoginFlag=1&autoLoginKeepTime=14&serviceUrl={}&{}",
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
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let is_scanned = env
            .data
            .get("isScanned")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);

        if env.return_code == 0 {
            if next_action == 210 || is_scanned == 1 && env.data.get("ticket").is_none() && env.data.get("tgt").is_none() {
                return Ok(LoginPollOutcome::ScannedPendingConfirm);
            }
            if next_action == 0 {
                let (ticket, session) =
                    self.finalize_login_success(&env.data, castgc, guid, area_id, account_hint)?;
                return Ok(LoginPollOutcome::Authenticated { ticket, session });
            }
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
            "{SDO_CAS_BASE}/authen/ssoLogin.json?tgt={}&guid={}&serviceUrl={}&{}",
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
            .map_err(|e| format!("CAS HTTP request failed: {e}"))?;

        let mut castgc = None;
        for hdr in resp.all("set-cookie") {
            if let Some(val) = extract_cookie_pair(hdr, "CASTGC") {
                if !val.is_empty() {
                    castgc = Some(val);
                    break;
                }
            }
        }

        let mut raw = resp
            .into_string()
            .map_err(|e| format!("failed reading CAS response body: {e}"))?;
        let json_slice = strip_jsonp(&raw);
        let parsed: CasEnvelope = serde_json::from_str(json_slice)
            .map_err(|e| format!("failed parsing CAS JSON envelope: {e}"))?;
        raw.zeroize();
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

fn extract_cas_error(env: &CasEnvelope) -> String {
    let reason = env
        .data
        .get("failReason")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("未知认证错误");
    format!("{reason} (code={}, type={})", env.return_code, env.error_type)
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
}
