//! Shengqu `NewVersionCenter` (`v3ctrl.xml`) CDN anti-leech URL signer.
//!
//! Clean-room implementation of `NewVersionCenter.dll` (`CDNAuth.cpp`):
//! 1. Fetches `v3ctrl.xml` for `gameid="100001900"`.
//! 2. Verifies/unwraps hex-encoded RSA-1024 PKCS#1 v1.5 Type-1 blocks (`m = c^65537 mod n`)
//!    using the official public key SPKI embedded in `NewVersionCenter.dll`.
//! 3. Signs CDN paths using Type-2 (`/<md5>/<hex_ts><path>`) or Type-1 (`/<ym_ts>/<md5><path>`)
//!    with the companion `Referer` header.
//!
//! Security Redline: `CdnAuthSigner` zeroizes derived keys in memory on drop and redacts `Debug`.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use sharlayan_core::md5::Md5Hasher;
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const CN_V3CTRL_XML_URL: &str =
    "https://downloader.dorado.sdo.com/v3launcher/100001900/v3ctrl.xml";
/// Shared Shengqu V3 launcher-shell CDN auth block ID inside `100001900/v3ctrl.xml` (from `ClientAllFilesCheck.dll`).
pub const CN_LAUNCHER_SHELL_AUTH_ID: &str = "791000827";

/// Public key SPKI embedded in official `NewVersionCenter.dll` (`0x10313048..0x10313124`).
const V3CTRL_PUBLIC_SPKI_B64: &str = "MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQCbHyTRH+DWw75sjRijIHobLf2rMNE3ob36WrpZePKU8V9ePQlLXvCVCQq4uFSF2KDtJwm9IBoSHzka36c38yMfYk/+FO/uIjcWOhgyzGbDajHQqtsKSTGqCWuoDdJiBDdb/fAVyvUToTaRFwpc8hYLn62iO8zhpevAa4tWgHDPFwIDAQAB";

#[derive(Clone, PartialEq, Eq)]
pub struct SignedCdnRequest {
    pub url: String,
    pub referer: Option<String>,
}

impl fmt::Debug for SignedCdnRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedCdnRequest")
            .field("url", &"[SIGNED_CDN_URL]")
            .field("has_referer", &self.referer.is_some())
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct CdnAuthSigner {
    auth_type: u8,
    cdn_key: String,
    referer: String,
}

impl fmt::Debug for CdnAuthSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CdnAuthSigner")
            .field("auth_type", &self.auth_type)
            .field("cdn_key", &"[REDACTED]")
            .finish()
    }
}

impl CdnAuthSigner {
    /// Creates a deterministic signer instance for offline Mock CDN integration tests.
    pub fn new_for_testing(
        auth_type: u8,
        cdn_key: impl Into<String>,
        referer: impl Into<String>,
    ) -> Self {
        Self {
            auth_type,
            cdn_key: cdn_key.into(),
            referer: referer.into(),
        }
    }

    /// Fetches `v3ctrl.xml` and initializes a `CdnAuthSigner` for `game_id` (`"100001900"`).
    pub fn fetch_for_game(agent: &ureq::Agent, game_id: &str) -> Result<Self, String> {
        let text = Self::fetch_v3ctrl_xml_text(agent)?;
        Self::from_v3ctrl_xml(&text, game_id)
    }

    /// Fetches `100001900/v3ctrl.xml` and returns candidate signers (`791000827` launcher shell + `100001900` game)
    /// for standalone `791000814/8821` launcher assets such as `m_def.jpg`.
    pub fn fetch_launcher_shell_signers(agent: &ureq::Agent) -> Result<Vec<Self>, String> {
        let text = Self::fetch_v3ctrl_xml_text(agent)?;
        let mut signers = Vec::with_capacity(2);
        if let Ok(s) = Self::from_v3ctrl_xml(&text, CN_LAUNCHER_SHELL_AUTH_ID) {
            signers.push(s);
        }
        if let Ok(s) = Self::from_v3ctrl_xml(&text, crate::CN_GAME_APP_ID) {
            if !signers.contains(&s) {
                signers.push(s);
            }
        }
        if signers.is_empty() {
            return Err("no usable <game> auth block found in v3ctrl.xml".to_string());
        }
        Ok(signers)
    }

    fn fetch_v3ctrl_xml_text(agent: &ureq::Agent) -> Result<String, String> {
        let resp = agent
            .get(CN_V3CTRL_XML_URL)
            .timeout(Duration::from_secs(15))
            .call()
            .map_err(|e| crate::auth::format_redacted_ureq_error("failed fetching v3ctrl.xml", e))?;
        let mut raw_bytes = Vec::with_capacity(16384);
        use std::io::Read as _;
        resp.into_reader()
            .take(512 * 1024 + 1)
            .read_to_end(&mut raw_bytes)
            .map_err(|e| format!("failed reading v3ctrl.xml body: {e}"))?;
        if raw_bytes.len() > 512 * 1024 {
            return Err("v3ctrl.xml exceeded 512 KiB safety limit".to_string());
        }
        Ok(String::from_utf8_lossy(&raw_bytes).into_owned())
    }

    /// Parses `v3ctrl.xml` (tolerating GBK XML prolog) and extracts signing parameters for `game_id`.
    pub fn from_v3ctrl_xml(xml: &str, game_id: &str) -> Result<Self, String> {
        Self::from_v3ctrl_xml_with_spki(xml, game_id, V3CTRL_PUBLIC_SPKI_B64)
    }

    fn from_v3ctrl_xml_with_spki(
        xml: &str,
        game_id: &str,
        spki_b64: &str,
    ) -> Result<Self, String> {
        let modulus = extract_rsa1024_modulus_from_spki(spki_b64)?;
        let game_block = extract_game_block(xml, game_id)
            .ok_or_else(|| format!("missing <game gameid=\"{game_id}\"> in v3ctrl.xml"))?;

        let auth_type = extract_tag_attr(game_block, "iplist", "type")
            .and_then(|v| v.trim().parse::<u8>().ok())
            .unwrap_or(2);

        let client_hex = extract_nested_tag_text(game_block, "client", "md5key")
            .ok_or_else(|| "missing <client><md5key> in v3ctrl.xml".to_string())?;
        let server_hex = extract_nested_tag_text(game_block, "server-let", "md5key")
            .ok_or_else(|| "missing <server-let><md5key> in v3ctrl.xml".to_string())?;
        let referer_hex = extract_nested_tag_text(game_block, "referer", "value2")
            .unwrap_or("");

        let client_plain = zeroize::Zeroizing::new(rsa1024_pkcs1_type1_open(&modulus, client_hex)?);
        let server_plain = zeroize::Zeroizing::new(rsa1024_pkcs1_type1_open(&modulus, server_hex)?);
        let referer = if referer_hex.trim().is_empty() {
            String::new()
        } else {
            let r = rsa1024_pkcs1_type1_open(&modulus, referer_hex)?;
            if r.contains('\r') || r.contains('\n') {
                return Err("decrypted v3ctrl referer contains invalid CR/LF characters".to_string());
            }
            r
        };

        if !client_plain.is_ascii() || !server_plain.is_ascii() {
            return Err("decrypted v3ctrl md5key contains non-ASCII characters".to_string());
        }
        if client_plain.len() < 16 || server_plain.len() < 16 {
            return Err("decrypted v3ctrl md5key shorter than 16 bytes".to_string());
        }

        let mut cdn_key = String::with_capacity(32);
        cdn_key.push_str(&client_plain[..16]);
        cdn_key.push_str(&server_plain[server_plain.len() - 16..]);

        Ok(Self {
            auth_type,
            cdn_key,
            referer,
        })
    }

    pub fn sign_url_now(&self, raw_url: &str) -> Result<SignedCdnRequest, String> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.sign_url_at(raw_url, now)
    }

    pub fn sign_url_at(&self, raw_url: &str, unix_secs: u64) -> Result<SignedCdnRequest, String> {
        let (origin, url_path, query_suffix) = split_origin_path_and_query(raw_url)?;
        let referer_opt = (!self.referer.is_empty()).then(|| self.referer.clone());

        let signed_url = match self.auth_type {
            2 => {
                let hex_ts = format!("{unix_secs:x}");
                let mut preimage =
                    String::with_capacity(self.cdn_key.len() + url_path.len() + hex_ts.len());
                preimage.push_str(&self.cdn_key);
                preimage.push_str(url_path);
                preimage.push_str(&hex_ts);
                let sig = Md5Hasher::digest_lower_hex(preimage.as_bytes());
                preimage.zeroize();
                format!("{origin}/{sig}/{hex_ts}{url_path}{query_suffix}")
            }
            1 => {
                let ym_ts = format_utc8_ymdhm(unix_secs);
                let mut preimage =
                    String::with_capacity(self.cdn_key.len() + ym_ts.len() + url_path.len());
                preimage.push_str(&self.cdn_key);
                preimage.push_str(&ym_ts);
                preimage.push_str(url_path);
                let sig = Md5Hasher::digest_lower_hex(preimage.as_bytes());
                preimage.zeroize();
                format!("{origin}/{ym_ts}/{sig}{url_path}{query_suffix}")
            }
            other => {
                // Fail closed: returning `raw_url` here would silently downgrade to an unsigned
                // request, bypassing the CDN anti-leech contract on any unrecognized `iplist`
                // type. Refuse instead of emitting a URL we cannot sign.
                return Err(format!(
                    "unsupported CDN auth type `{other}`; refusing to emit an unsigned URL (fail-closed)"
                ));
            }
        };

        Ok(SignedCdnRequest {
            url: signed_url,
            referer: referer_opt,
        })
    }
}

fn split_origin_path_and_query(raw_url: &str) -> Result<(&str, &str, &str), String> {
    let trimmed = raw_url.trim();
    let without_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let scheme_end = without_frag
        .find("://")
        .ok_or_else(|| {
            crate::auth::sanitize_http_error_secrets(&format!("URL missing scheme: {trimmed}"))
        })?
        + 3;
    let rel_slash = without_frag[scheme_end..].find('/').ok_or_else(|| {
        crate::auth::sanitize_http_error_secrets(&format!(
            "URL missing path component: {trimmed}"
        ))
    })?;
    let split_idx = scheme_end + rel_slash;
    let path_and_query = &without_frag[split_idx..];
    let (url_path, query_suffix) = match path_and_query.find('?') {
        Some(q_pos) => (&path_and_query[..q_pos], &path_and_query[q_pos..]),
        None => (path_and_query, ""),
    };
    Ok((&without_frag[..split_idx], url_path, query_suffix))
}

fn is_xml_tag_boundary(after_tag_name: &str) -> bool {
    matches!(
        after_tag_name.as_bytes().first(),
        Some(b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')
    )
}

fn extract_attr_from_open_tag<'a>(open_tag_attrs: &'a str, attr_name: &str) -> Option<&'a str> {
    let mut scan = open_tag_attrs;
    let mut offset = 0usize;
    while let Some(rel) = scan.find(attr_name) {
        let abs = offset + rel;
        let preceded_by_boundary = abs == 0
            || open_tag_attrs.as_bytes()[abs - 1].is_ascii_whitespace();
        let after_name = &open_tag_attrs[abs + attr_name.len()..];
        let after_ws = after_name.trim_start();
        if preceded_by_boundary {
            if let Some(after_eq) = after_ws.strip_prefix('=') {
                let after_eq_ws = after_eq.trim_start();
                if let Some(quote) = after_eq_ws.chars().next().filter(|&c| c == '"' || c == '\'') {
                    let val_start = &after_eq_ws[quote.len_utf8()..];
                    if let Some(end_q) = val_start.find(quote) {
                        return Some(&val_start[..end_q]);
                    }
                }
            }
        }
        let step = rel + attr_name.len();
        offset += step;
        scan = &scan[step..];
    }
    None
}

fn extract_game_block<'a>(xml: &'a str, game_id: &str) -> Option<&'a str> {
    let mut rest = xml;
    while let Some(pos) = rest.find("<game") {
        let after_game = &rest[pos..];
        if !is_xml_tag_boundary(&after_game["<game".len()..]) {
            rest = &after_game["<game".len()..];
            continue;
        }
        let tag_close = after_game.find('>')?;
        let open_tag_attrs = &after_game["<game".len()..tag_close];
        let body_after = &after_game[tag_close + 1..];
        let end_game = body_after.find("</game>")?;
        if extract_attr_from_open_tag(open_tag_attrs, "gameid")
            .is_some_and(|id| id.trim() == game_id)
        {
            return Some(&body_after[..end_game]);
        }
        rest = &body_after[end_game + "</game>".len()..];
    }
    None
}

fn extract_nested_tag_text<'a>(block: &'a str, outer: &str, inner: &str) -> Option<&'a str> {
    let o_open = format!("<{outer}");
    let o_close = format!("</{outer}>");
    let mut search = block;
    while let Some(s1) = search.find(&o_open) {
        let s1_body = &search[s1 + o_open.len()..];
        if !is_xml_tag_boundary(s1_body) {
            search = s1_body;
            continue;
        }
        let gt1 = s1_body.find('>')?;
        let inner_region = &s1_body[gt1 + 1..];
        let e1 = inner_region.find(&o_close)?;
        let scoped = &inner_region[..e1];

        let i_open = format!("<{inner}>");
        let i_close = format!("</{inner}>");
        let is = scoped.find(&i_open)? + i_open.len();
        let ie = scoped[is..].find(&i_close)? + is;
        return Some(scoped[is..ie].trim());
    }
    None
}

fn extract_tag_attr<'a>(block: &'a str, tag: &str, attr: &str) -> Option<&'a str> {
    let t_open = format!("<{tag}");
    let mut search = block;
    while let Some(s) = search.find(&t_open) {
        let after = &search[s + t_open.len()..];
        if !is_xml_tag_boundary(after) {
            search = after;
            continue;
        }
        let gt = after.find('>')?;
        let attrs = &after[..gt];
        if let Some(val) = extract_attr_from_open_tag(attrs, attr) {
            return Some(val);
        }
        search = &after[gt + 1..];
    }
    None
}

// ============================================================================
// Pure-Rust 1024-bit RSA Public Key Operation (`m = c^65537 mod n`)
// ============================================================================

fn extract_rsa1024_modulus_from_spki(spki_b64: &str) -> Result<[u8; 128], String> {
    let der = B64
        .decode(spki_b64.trim())
        .map_err(|_| "invalid SPKI base64".to_string())?;
    // ASN.1 INTEGER tag for 1024-bit unsigned modulus with leading 0x00 sign byte: `02 81 81 00`
    let marker = [0x02u8, 0x81, 0x81, 0x00];
    let pos = der
        .windows(marker.len())
        .position(|w| w == marker)
        .ok_or_else(|| "RSA-1024 modulus ASN.1 marker not found in SPKI".to_string())?
        + marker.len();
    if pos + 128 > der.len() {
        return Err("truncated RSA-1024 SPKI modulus".to_string());
    }
    let mut n = [0u8; 128];
    n.copy_from_slice(&der[pos..pos + 128]);
    Ok(n)
}

fn rsa1024_pkcs1_type1_open(modulus: &[u8; 128], hex_cipher: &str) -> Result<String, String> {
    let clean: String = hex_cipher.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.len() != 256 {
        return Err(format!(
            "expected 256 hex chars for RSA-1024 block, got {}",
            clean.len()
        ));
    }
    let mut c = [0u8; 128];
    for i in 0..128 {
        c[i] = u8::from_str_radix(&clean[i * 2..i * 2 + 2], 16)
            .map_err(|_| "invalid hex in v3ctrl RSA ciphertext".to_string())?;
    }
    if c.as_slice() >= modulus.as_slice() {
        c.zeroize();
        return Err("RSA-1024 ciphertext out of range (c >= modulus)".to_string());
    }

    // e = 65537 = 2^16 + 1 => 16 modular squarings + 1 modular multiplication
    let mut acc = c;
    for _ in 0..16 {
        acc = mod_mul_1024(&acc, &acc, modulus);
    }
    let mut m = mod_mul_1024(&acc, &c, modulus);
    acc.zeroize();
    c.zeroize();

    let res = (|| -> Result<String, String> {
        if m[0] != 0x00 || m[1] != 0x01 {
            return Err("invalid PKCS#1 v1.5 Type-1 block header".to_string());
        }
        let mut idx = 2usize;
        while idx < 128 && m[idx] == 0xFF {
            idx += 1;
        }
        if !(10..128).contains(&idx) || m[idx] != 0x00 {
            return Err("invalid PKCS#1 v1.5 Type-1 padding separator".to_string());
        }
        std::str::from_utf8(&m[idx + 1..])
            .map(str::to_owned)
            .map_err(|_| "decrypted v3ctrl block is not valid UTF-8".to_string())
    })();
    m.zeroize();
    res
}

/// Computes `(a * b) mod n` on 1024-bit big-endian unsigned integers (`a, b < n`, `n` < 2^1024).
fn mod_mul_1024(a: &[u8; 128], b: &[u8; 128], n: &[u8; 128]) -> [u8; 128] {
    let mut rem = [0u8; 129];
    let mut b_ext = [0u8; 129];
    b_ext[1..129].copy_from_slice(b);
    let mut n_ext = [0u8; 129];
    n_ext[1..129].copy_from_slice(n);

    for &byte in a.iter() {
        for shift in (0..8).rev() {
            // rem = rem << 1
            let mut carry = 0u8;
            for r in rem.iter_mut().rev() {
                let next = (*r << 1) | carry;
                carry = *r >> 7;
                *r = next;
            }
            if ge_129(&rem, &n_ext) {
                sub_assign_129(&mut rem, &n_ext);
            }
            if (byte >> shift) & 1 != 0 {
                add_assign_129(&mut rem, &b_ext);
                if ge_129(&rem, &n_ext) {
                    sub_assign_129(&mut rem, &n_ext);
                }
            }
        }
    }

    let mut out = [0u8; 128];
    out.copy_from_slice(&rem[1..129]);
    out
}

#[inline]
fn ge_129(lhs: &[u8; 129], rhs: &[u8; 129]) -> bool {
    for i in 0..129 {
        if lhs[i] != rhs[i] {
            return lhs[i] > rhs[i];
        }
    }
    true
}

#[inline]
fn add_assign_129(lhs: &mut [u8; 129], rhs: &[u8; 129]) {
    let mut carry = 0u16;
    for i in (0..129).rev() {
        let sum = lhs[i] as u16 + rhs[i] as u16 + carry;
        lhs[i] = sum as u8;
        carry = sum >> 8;
    }
}

#[inline]
fn sub_assign_129(lhs: &mut [u8; 129], rhs: &[u8; 129]) {
    let mut borrow = 0i16;
    for i in (0..129).rev() {
        let diff = lhs[i] as i16 - rhs[i] as i16 - borrow;
        if diff < 0 {
            lhs[i] = (diff + 256) as u8;
            borrow = 1;
        } else {
            lhs[i] = diff as u8;
            borrow = 0;
        }
    }
}

/// Formats `unix_secs` in UTC+8 (`Asia/Shanghai`) as `YYYYMMDDHHMM` using Howard Hinnant's civil calendar algorithm.
fn format_utc8_ymdhm(unix_secs: u64) -> String {
    let local = unix_secs + 8 * 3600;
    let days = (local / 86_400) as i64;
    let rem = local % 86_400;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}{m:02}{d:02}{hour:02}{minute:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_type2_and_type1_signed_urls_with_redacted_debug() {
        let signer_t2 = CdnAuthSigner {
            auth_type: 2,
            cdn_key: "0123456789abcdefFEDCBA9876543210".into(),
            referer: "http://example.sdo.com".into(),
        };
        let dbg = format!("{signer_t2:?}");
        assert!(!dbg.contains("0123456789abcdef"));

        let req = signer_t2
            .sign_url_at(
                "https://ff14.jijiagames.com/v3client/build/100001900/8847/diff/test.dat",
                0x674b_0000,
            )
            .unwrap();
        // Independent golden MD5 digest (`python3 hashlib.md5`) for Type-2:
        assert_eq!(
            req.url,
            "https://ff14.jijiagames.com/3ac6da072ef9b7f4938e93db9d51ba18/674b0000/v3client/build/100001900/8847/diff/test.dat"
        );
        assert_eq!(req.referer.as_deref(), Some("http://example.sdo.com"));

        // Verify UTC+8 formatting & independent golden MD5 digest for Type-1 (`1_796_025_600` -> `202611301600`):
        assert_eq!(format_utc8_ymdhm(1_796_025_600), "202611301600");
        let signer_t1 = CdnAuthSigner {
            auth_type: 1,
            cdn_key: "0123456789abcdefFEDCBA9876543210".into(),
            referer: "http://example.sdo.com".into(),
        };
        let req_t1 = signer_t1
            .sign_url_at(
                "https://ff14.jijiagames.com/v3client/build/100001900/8847/diff/test.dat",
                1_796_025_600,
            )
            .unwrap();
        assert_eq!(
            req_t1.url,
            "https://ff14.jijiagames.com/202611301600/fc8e1dba10169bb116eeab56781ea64a/v3client/build/100001900/8847/diff/test.dat"
        );
    }

    #[test]
    fn unseals_rsa1024_v3ctrl_xml_rejects_gameid_prefix_collision_and_non_ascii_without_panic() {
        const TEST_SPKI: &str = "MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQCO/NL9VRsf52xOLp2gxoiitKEGBktUlfbdzgHOP+K0PxS/cECVp6a33lXoagwc7Pnlu6GgMe52SnCnY9HkgpR0lrNVfqJlnGhai3N5/+eK9hKWKeYaB9MXT3CfiM2cD0lbhST9MZ/FMED++iF5QvYZ+wIxjrbNdaJblga1TZgu+QIDAQAB";
        const CLIENT_OK: &str = "5478b0cb90555ef92db83beca502faec737ed00e4e4293de5ce03c86f7a765c54b79b3d096821e7b39274db0f4842e0c0ebd360a00486735d79d2ff2066fd09c2f8a9440f3ab425b45f56ff17445d097923dffb6ac5e98d50d243ad90d0e6ac4713fa546a060d6d1755c0687f635f81279feae92776d1fe667f560296d0def59";
        const SERVER_OK: &str = "8b890cdd8e73747223ac2ea8a60279842af3f51eb17487f572db978c75c0c9883e9f394441f3e97446c0e3ac494e34caaae8e8e172a3e608f1b0ae53b4a60698315caa036ffd4fc3855752b6a33c67389865eac7fba19c51211ec793afcb6a208a811078fca81d2573b991afd21730bdbee0931ad5ae6c83b11d2d4cf0568014";
        const REFERER_OK: &str = "66d2546145bf67c64e0c094cf765fa7f75f38f312f2fe4376e0de9f1bfd3faba3e2be36471ce3f7b31a483761bd2f23803ebae19cdf7c332c201cf3a5b8aaada8b71c186b2789a49d3effe2f49cf9db217f88c25e41024e3ecab8249f69250248cef025b738b78825ecdb7d1505b6303435e080eccd08a3d31bfbc1d18af0a0a";
        const NON_ASCII: &str = "80f3920244388bfdf49354af56209dc978a4dc4de98be7cbf5cd4db14f82d45631521fee5f8d7beea39d1185c29257aa9d9b971ac21754c03a4377e27a3a0229244411eab5a230b0382ebe9188598ac48b39117e4a4b885fd8bead84ac0dd0a6348ebec70cd8ff7856fdfd939c301ce265930ba65e304833ebfe0d40a5dc047c";

        // Prefix decoys (`gameid="1000019002"` and `<gameinfo gameid="100001900">`) must be skipped!
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"gb2312\"?>\
             <root>\
               <gameinfo gameid=\"100001900\"><client><md5key>{NON_ASCII}</md5key></client></gameinfo>\
               <game gameid=\"1000019002\"><iplist type=\"1\"/><client><md5key>{NON_ASCII}</md5key></client><server-let><md5key>{NON_ASCII}</md5key></server-let></game>\
               <game other_gameid=\"999\" gameid=\"100001900\">\
                 <iplist sub_type=\"1\" type=\"2\"/>\
                 <client><md5key>{CLIENT_OK}</md5key></client>\
                 <server-let><md5key>{SERVER_OK}</md5key></server-let>\
                 <referer><value2>{REFERER_OK}</value2></referer>\
               </game>\
             </root>"
        );
        let signer = CdnAuthSigner::from_v3ctrl_xml_with_spki(&xml, "100001900", TEST_SPKI).unwrap();
        assert_eq!(signer.auth_type, 2);
        assert_eq!(signer.cdn_key, "CLIENTKEY_PREFIXSERVER_SUFFIX_16");
        assert_eq!(signer.referer, "http://test.sdo.com/launcher");

        // Multi-byte UTF-8 md5key crossing byte 16 must return Err cleanly (never panic!)
        let bad_xml = format!(
            "<root><game gameid=\"100001900\">\
               <client><md5key>{NON_ASCII}</md5key></client>\
               <server-let><md5key>{SERVER_OK}</md5key></server-let>\
             </game></root>"
        );
        let err = CdnAuthSigner::from_v3ctrl_xml_with_spki(&bad_xml, "100001900", TEST_SPKI)
            .unwrap_err();
        assert!(err.contains("non-ASCII"), "unexpected error: {err}");
    }

    #[test]
    fn unknown_auth_type_fails_closed_instead_of_emitting_an_unsigned_url() {
        for auth_type in [0u8, 3, 9, 255] {
            let signer =
                CdnAuthSigner::new_for_testing(auth_type, "0123456789abcdef", "");
            let err = signer
                .sign_url_at(
                    "https://ff14.jijiagames.com/v3client/build/100001900/8847/diff/test.dat",
                    0x674b_0000,
                )
                .expect_err("unknown auth type must fail closed");
            assert!(
                err.contains("unsupported CDN auth type"),
                "auth_type {auth_type} returned unexpected error: {err}"
            );
        }
    }
}
