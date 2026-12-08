//! Multi-round LAN companion v2 backend adapter bridging `sharlayan-lan-auth` to Shengqu `SdoCasClient`.
//!
//! Coordinates the handheld mobile-assisted authentication flow:
//! 1. Mutual ECDH SAS confirmation (enforced by `sharlayan-lan-auth`)
//! 2. Account input (`begin_account`)
//! 3. Automatic Daoyu 1-tap Push pre-check & trigger (`getPushMessageStatus` + `sendPushMessage`)
//! 4. Seamless fallback to password / 6-char alphanumeric Daoyu dynamic password
//! 5. Credential verification on handheld (blocking extra-verification / risk-control accounts
//!    with the unified `"无法登录"` guidance screen)

use std::sync::Mutex;

use sharlayan_core::config::SavedAuthSession;
use sharlayan_core::region::{mask_account, SensitiveTicket};
use sharlayan_lan_auth::{
    classify_credential_channel, AccountStepOutcome, CredentialChannel, CredentialStepOutcome,
    LanAuthBackend, PushPollStepOutcome,
};
use zeroize::Zeroize;

use crate::auth::{
    is_cas_risk_control_error, LoginPollOutcome, PrimaryCredentialOutcome, PushLoginChallenge,
    SdoCasClient,
};

#[derive(Default)]
struct CnSessionInner {
    account: String,
    active_push: Option<PushLoginChallenge>,
}

impl Drop for CnSessionInner {
    fn drop(&mut self) {
        self.account.zeroize();
        self.active_push = None;
    }
}

pub struct CnLanAuthBackend {
    cas: SdoCasClient,
    area_id: String,
    inner: Mutex<CnSessionInner>,
}

impl CnLanAuthBackend {
    pub fn new(area_id: impl Into<String>) -> Self {
        Self::with_cas_client(area_id, SdoCasClient::new())
    }

    pub fn with_cas_client(area_id: impl Into<String>, cas: SdoCasClient) -> Self {
        Self {
            cas,
            area_id: area_id.into(),
            inner: Mutex::new(CnSessionInner::default()),
        }
    }
}

impl LanAuthBackend for CnLanAuthBackend {
    type Output = (SensitiveTicket, SavedAuthSession);

    fn begin_account(&self, account: &str) -> Result<AccountStepOutcome, String> {
        let trimmed = account.trim();
        if trimmed.is_empty() {
            return Err("请输入盛趣通行证、手机号或邮箱".to_string());
        }
        let masked = mask_account(trimmed);

        {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "认证会话锁异常".to_string())?;
            if let Some(prev_push) = guard.active_push.take() {
                self.cas.cancel_daoyu_push(&prev_push, &self.area_id);
            }
            guard.account.zeroize();
            guard.account.push_str(trimmed);
        }

        // Step 3: Check Daoyu push availability and auto-send 1-tap push if eligible;
        // any non-fatal unavailability cleanly falls back to Step 4 (password / dynamic code).
        if let Ok(status) = self.cas.get_push_message_status(trimmed, &self.area_id) {
            if !status.can_push {
                return Ok(AccountStepOutcome::FallbackPassword {
                    account_masked: masked,
                    reason: status
                        .reason
                        .unwrap_or_else(|| "当前账号未启用叨鱼一键登录，请输入动态密码或静态密码".to_string()),
                });
            }
        }

        match self.cas.request_daoyu_push(trimmed, &self.area_id) {
            Ok(challenge) => {
                let serial = challenge.serial_num.clone();
                let mut guard = self
                    .inner
                    .lock()
                    .map_err(|_| "认证会话锁异常".to_string())?;
                guard.active_push = Some(challenge);
                Ok(AccountStepOutcome::PushSent {
                    account_masked: masked,
                    serial_num: serial,
                })
            }
            Err(reason) => Ok(AccountStepOutcome::FallbackPassword {
                account_masked: masked,
                reason,
            }),
        }
    }

    fn poll_push(&self) -> Result<PushPollStepOutcome<Self::Output>, String> {
        let challenge = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| "认证会话锁异常".to_string())?;
            guard.active_push.clone()
        };
        let Some(ch) = challenge else {
            return Ok(PushPollStepOutcome::FallbackPassword {
                account_masked: self.current_masked_account(),
                reason: "当前无进行中的一键推送，请输入动态密码或静态密码".to_string(),
            });
        };

        match self.cas.poll_daoyu_push(&ch, &self.area_id) {
            Ok(LoginPollOutcome::WaitingScan | LoginPollOutcome::ScannedPendingConfirm) => {
                Ok(PushPollStepOutcome::Pending)
            }
            Ok(LoginPollOutcome::Authenticated { ticket, session }) => {
                let masked = ticket.account_masked().to_string();
                if let Ok(mut guard) = self.inner.lock() {
                    guard.active_push = None;
                }
                Ok(PushPollStepOutcome::Authenticated {
                    account_masked: masked,
                    output: (ticket, session),
                })
            }
            Ok(LoginPollOutcome::Expired(msg)) => {
                if let Ok(mut guard) = self.inner.lock() {
                    guard.active_push = None;
                }
                Ok(PushPollStepOutcome::FallbackPassword {
                    account_masked: ch.account_masked.clone(),
                    reason: msg,
                })
            }
            Err(err) => {
                if let Ok(mut guard) = self.inner.lock() {
                    guard.active_push = None;
                }
                Ok(PushPollStepOutcome::FallbackPassword {
                    account_masked: ch.account_masked.clone(),
                    reason: err,
                })
            }
        }
    }

    fn cancel_push(&self) -> AccountStepOutcome {
        let mut prev = None;
        let masked = if let Ok(mut guard) = self.inner.lock() {
            prev = guard.active_push.take();
            mask_account(&guard.account)
        } else {
            "已输入账号".to_string()
        };
        if let Some(ch) = prev {
            self.cas.cancel_daoyu_push(&ch, &self.area_id);
        }
        AccountStepOutcome::FallbackPassword {
            account_masked: masked,
            reason: "已切换至密码 / 叨鱼动态密码登录".to_string(),
        }
    }

    fn submit_credential(
        &self,
        channel: CredentialChannel,
        secret: &str,
    ) -> Result<CredentialStepOutcome<Self::Output>, String> {
        let account = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "认证会话锁异常".to_string())?;
            if let Some(prev_push) = guard.active_push.take() {
                self.cas.cancel_daoyu_push(&prev_push, &self.area_id);
            }
            guard.account.clone()
        };

        if account.trim().is_empty() {
            return Ok(CredentialStepOutcome::RetryError {
                message: "请先输入登录账号".to_string(),
            });
        }

        let effective_channel = match channel {
            CredentialChannel::Auto => classify_credential_channel(secret),
            explicit => explicit,
        };

        let result = match effective_channel {
            CredentialChannel::DaoyuOtp => {
                match self
                    .cas
                    .login_with_daoyu_dynamic_code(Some(&account), secret, &self.area_id)
                {
                    Ok((ticket, session)) => {
                        let masked = ticket.account_masked().to_string();
                        Ok(CredentialStepOutcome::Authenticated {
                            account_masked: masked,
                            output: (ticket, session),
                        })
                    }
                    Err(msg) => {
                        // Edge case: if frontend used Auto on a 6-char lowercase static password, retry exact case once
                        if channel == CredentialChannel::Auto
                            && secret.chars().any(|c| c.is_ascii_lowercase())
                        {
                            return self.try_static_password_step(&account, secret);
                        }
                        Ok(CredentialStepOutcome::RetryError { message: msg })
                    }
                }
            }
            CredentialChannel::Password | CredentialChannel::Auto => {
                self.try_static_password_step(&account, secret)
            }
        };

        let mut acc_cleanup = account;
        acc_cleanup.zeroize();
        result
    }
}

impl CnLanAuthBackend {
    fn current_masked_account(&self) -> String {
        self.inner
            .lock()
            .map(|g| mask_account(&g.account))
            .unwrap_or_else(|_| "已输入账号".to_string())
    }

    fn try_static_password_step(
        &self,
        account: &str,
        password: &str,
    ) -> Result<CredentialStepOutcome<(SensitiveTicket, SavedAuthSession)>, String> {
        match self
            .cas
            .submit_primary_password_step(account, password, &self.area_id)
        {
            Ok(PrimaryCredentialOutcome::Authenticated { ticket, session }) => {
                let masked = ticket.account_masked().to_string();
                Ok(CredentialStepOutcome::Authenticated {
                    account_masked: masked,
                    output: (ticket, session),
                })
            }
            Ok(PrimaryCredentialOutcome::NeedSecondaryOtp { prompt }) => {
                let masked = mask_account(account);
                Ok(CredentialStepOutcome::NeedSecondaryOtp {
                    account_masked: masked,
                    prompt,
                })
            }
            Err(msg) => {
                if is_cas_risk_control_error(&msg) {
                    let masked = mask_account(account);
                    return Ok(CredentialStepOutcome::NeedSecondaryOtp {
                        account_masked: masked,
                        prompt: "服务器要求你进行额外验证。这导致 Sharlayan 无法直接登录到你的通行证。"
                            .to_string(),
                    });
                }
                Ok(CredentialStepOutcome::RetryError { message: msg })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn cn_lan_auth_backend_integrates_with_mock_cas_for_extra_verification_otp_and_secret_redaction() {
        const SECRET_PW_SENTINEL: &str = "SENTINEL_LAN_PW_778899";

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_srv = std::sync::Arc::clone(&stop);

        let server = thread::spawn(move || {
            while !stop_srv.load(std::sync::atomic::Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                if stop_srv.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf[..n]);

                let (status, body) = if req.contains("getPushMessageStatus.json") {
                    (
                        "200 OK",
                        r#"{"return_code":0,"data":{"appInstallStatus":0,"pushMessageSwitchStatus":0,"blackListStatus":0}}"#,
                    )
                } else if req.contains("getGuid.json") {
                    ("200 OK", r#"{"return_code":0,"data":{"guid":"g_lan_01"}}"#)
                } else if req.contains("staticLogin.json") && req.contains(SECRET_PW_SENTINEL) {
                    ("500 Internal Server Error", "CAS upstream crash")
                } else if req.contains("staticLogin.json") && req.contains("password=risk_next_action") {
                    (
                        "200 OK",
                        r#"{"return_code":0,"data":{"nextAction":2,"failReason":"需短信验证"}}"#,
                    )
                } else if req.contains("staticLogin.json") && req.contains("password=risk_err_code") {
                    (
                        "200 OK",
                        r#"{"return_code":-10821099,"error_type":1,"data":{"failReason":"检测到异地登录，请完成手机验证"}}"#,
                    )
                } else if req.contains("staticLogin.json") && req.contains("password=BSTFMV") {
                    (
                        "200 OK",
                        r#"{"return_code":0,"data":{"nextAction":0,"ticket":"TK_OTP_OK","sndaId":"10086","tgt":"TGT_OK"}}"#,
                    )
                } else {
                    ("404 Not Found", "{}")
                };

                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let cas = SdoCasClient::with_base_url(format!("http://{addr}"));
        let backend = CnLanAuthBackend::with_cas_client("8", cas);

        // 1. Account without push falls back cleanly to password/OTP entry
        match backend.begin_account("13800138000").unwrap() {
            AccountStepOutcome::FallbackPassword { account_masked, .. } => {
                assert!(account_masked.contains("***"));
            }
            _ => panic!("expected FallbackPassword"),
        }

        // 2. CAS HTTP 500 on staticLogin must return RetryError WITHOUT leaking `SECRET_PW_SENTINEL`
        match backend
            .submit_credential(CredentialChannel::Password, SECRET_PW_SENTINEL)
            .unwrap()
        {
            CredentialStepOutcome::RetryError { message } => {
                assert!(
                    !message.contains(SECRET_PW_SENTINEL),
                    "LAN RetryError leaked password sentinel: {message}"
                );
                assert!(
                    !message.contains("13800138000"),
                    "LAN RetryError leaked raw account PII: {message}"
                );
            }
            _ => panic!("expected RetryError on HTTP 500"),
        }

        // 3. `nextAction != 0` triggers `NeedSecondaryOtp` ("无法登录" guidance screen)
        match backend
            .submit_credential(CredentialChannel::Password, "risk_next_action")
            .unwrap()
        {
            CredentialStepOutcome::NeedSecondaryOtp { prompt, .. } => {
                assert!(prompt.contains("额外验证"));
            }
            _ => panic!("expected NeedSecondaryOtp for nextAction != 0"),
        }

        // 4. Risk-control `return_code != 0` ALSO triggers `NeedSecondaryOtp` ("无法登录" guidance screen)
        match backend
            .submit_credential(CredentialChannel::Password, "risk_err_code")
            .unwrap()
        {
            CredentialStepOutcome::NeedSecondaryOtp { prompt, .. } => {
                assert!(prompt.contains("额外验证"));
            }
            _ => panic!("expected NeedSecondaryOtp for risk-control error"),
        }

        // 5. Returning and submitting 6-char Daoyu dynamic code (`bstfmv` -> `BSTFMV`) authenticates!
        match backend
            .submit_credential(CredentialChannel::Auto, "bstfmv")
            .unwrap()
        {
            CredentialStepOutcome::Authenticated { output: (ticket, _), .. } => {
                assert_eq!(ticket.ticket(), "TK_OTP_OK");
                assert_eq!(ticket.snda_id(), "10086");
            }
            _ => panic!("expected Authenticated via Daoyu dynamic code"),
        }

        drop(backend);
        stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = std::net::TcpStream::connect(addr);
        let _ = server.join();
    }
}
