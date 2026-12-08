//! Multi-round LAN companion v2 backend adapter bridging `sharlayan-lan-auth` to Shengqu `SdoCasClient`.
//!
//! Coordinates the 5-step YouTube-on-TV style handheld authentication flow:
//! 1. Mutual ECDH SAS confirmation (enforced by `sharlayan-lan-auth`)
//! 2. Account input (`begin_account`)
//! 3. Automatic Daoyu 1-tap Push pre-check & trigger (`getPushMessageStatus` + `sendPushMessage`)
//! 4. Seamless fallback to password / 6-char alphanumeric Daoyu dynamic password
//! 5. Credential verification on handheld (including stateful `nextAction != 0` secondary OTP)

use std::sync::Mutex;

use sharlayan_core::config::SavedAuthSession;
use sharlayan_core::region::{mask_account, SensitiveTicket};
use sharlayan_lan_auth::{
    classify_credential_channel, AccountStepOutcome, CredentialChannel, CredentialStepOutcome,
    LanAuthBackend, PushPollStepOutcome,
};
use zeroize::Zeroize;

use crate::auth::{
    is_cas_risk_control_error, LoginPollOutcome, PendingSecondaryOtp, PrimaryCredentialOutcome,
    PushLoginChallenge, SdoCasClient,
};

#[derive(Default)]
struct CnSessionInner {
    account: String,
    active_push: Option<PushLoginChallenge>,
    pending_secondary: Option<PendingSecondaryOtp>,
}

impl Drop for CnSessionInner {
    fn drop(&mut self) {
        self.account.zeroize();
        self.active_push = None;
        self.pending_secondary = None;
    }
}

pub struct CnLanAuthBackend {
    cas: SdoCasClient,
    area_id: String,
    inner: Mutex<CnSessionInner>,
}

impl CnLanAuthBackend {
    pub fn new(area_id: impl Into<String>) -> Self {
        Self {
            cas: SdoCasClient::new(),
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
            guard.pending_secondary = None;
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
        let (account, pending_opt) = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| "认证会话锁异常".to_string())?;
            if let Some(prev_push) = guard.active_push.take() {
                self.cas.cancel_daoyu_push(&prev_push, &self.area_id);
            }
            (guard.account.clone(), guard.pending_secondary.clone())
        };

        if account.trim().is_empty() {
            return Ok(CredentialStepOutcome::RetryError {
                message: "请先输入登录账号".to_string(),
            });
        }

        let effective_channel = match channel {
            CredentialChannel::Auto => {
                if pending_opt.is_some() {
                    CredentialChannel::SecondaryOtp
                } else {
                    classify_credential_channel(secret)
                }
            }
            explicit => explicit,
        };

        let result = match effective_channel {
            CredentialChannel::SecondaryOtp => {
                let Some(ref pending) = pending_opt else {
                    return Ok(CredentialStepOutcome::RetryError {
                        message: "二次验证上下文已失效，请重新输入密码".to_string(),
                    });
                };
                match self.cas.complete_secondary_otp_step(pending, secret) {
                    Ok((ticket, session)) => {
                        let masked = ticket.account_masked().to_string();
                        if let Ok(mut guard) = self.inner.lock() {
                            guard.pending_secondary = None;
                        }
                        Ok(CredentialStepOutcome::Authenticated {
                            account_masked: masked,
                            output: (ticket, session),
                        })
                    }
                    Err(msg) => Ok(CredentialStepOutcome::RetryError { message: msg }),
                }
            }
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
            Ok(PrimaryCredentialOutcome::NeedSecondaryOtp { .. }) => {
                let masked = mask_account(account);
                if let Ok(mut guard) = self.inner.lock() {
                    guard.pending_secondary = None;
                }
                Ok(CredentialStepOutcome::NeedSecondaryOtp {
                    account_masked: masked,
                    prompt: "服务器要求你进行额外验证。这导致 Sharlayan 无法直接登录到你的通行证。"
                        .to_string(),
                })
            }
            Err(msg) => {
                if is_cas_risk_control_error(&msg) {
                    let masked = mask_account(account);
                    if let Ok(mut guard) = self.inner.lock() {
                        guard.pending_secondary = None;
                    }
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
