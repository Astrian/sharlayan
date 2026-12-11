//! Automated CI QA End-to-End Test Suite for `sharlayan-cn`:
//! 1. In-process Mock Shengqu V3 CDN with Type-2 anti-leech signature verification,
//!    HTTP `206 Partial Content` `Range` support, and mid-stream TCP disconnect fault injection:
//!    - Zero-to-full client installation (`install_cn_client_from_endpoints`) + deferred markers
//!    - Multi-hop incremental patch chain (`0.0.0.1 -> 0.0.0.2 -> 0.0.0.3`) + crash-resume recovery
//!    - Dual storage policy (`NvmeSsd` vs `RemovableFlash`) parity against Ground-Truth SHA-256 Oracle
//!    - Tamper detection (`Fast` + `Deep` verify) & UTF-16LE `apppc` single-file repair
//! 2. Clean-room synthetic PE32 + `MSFT` TypeLib read-only extraction/patching & Fake Proton COM launch
//! 3. Security Redline zero-secret-leak `Debug` audit & `0600` permission verification

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crc32fast::Hasher as Crc32Hasher;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};

use sharlayan_cn::auth::is_cas_risk_control_error;
use sharlayan_cn::cdn_auth::CdnAuthSigner;
use sharlayan_cn::com_bridge::launch_cn_game;
use sharlayan_cn::typelib::{
    extract_pe_typelib_resource, generate_compat_typelib, patch_msft_typelib,
};
use sharlayan_cn::updater::{
    better_ssd_relay_dir, build_apppc_file_url, build_patch_http_agent,
    execute_cn_update_plan_with_signer, install_cn_client_from_endpoints, parse_all_files_list,
    repair_cn_damaged_files_with_signer, DownloadControl, PatchUpdatePlan,
};
use sharlayan_cn::{plan_shortest_patch_chain, CnSdoProvider, PatchEdge, CN_GAME_APP_ID};
use sharlayan_core::config::SavedAuthSession;
use sharlayan_core::md5::Md5Hasher;
use sharlayan_core::proton::{assemble_prefix_ff14_symlinks, ProtonInstallation};
use sharlayan_core::region::{DataCenterRoute, RegionProvider, SensitiveTicket};
use sharlayan_core::storage::{IoSchedulePolicy, StorageKind};
use sharlayan_core::verify::{verify_manifest_files, VerifyIndex, VerifyMode};

const TEST_CDN_KEY: &str = "A1B2C3D4E5F60718293A4B5C6D7E8F90";
const TEST_REFERER: &str = "http://ff.sdo.com";

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn deterministic_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut s = seed ^ 0x517C_C1B7_2722_0A95;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        out.push((s & 0xFF) as u8);
    }
    out
}

/// Snapshot every file under `root` (excluding only `.sharlayan-verify-index.json`)
/// into a canonical `rel_path -> (raw_bytes, sha256_hex)` map for Ground-Truth Oracle comparison!
/// Note: `.sharlayan-staging` is NOT excluded, so any leaked staged `.zip` / `.part` file on either
/// NVMe or MicroSD direct-write paths will immediately fail `assert_trees_identical_to_oracle`!
fn snapshot_tree_oracle(root: &Path) -> BTreeMap<String, (Vec<u8>, String)> {
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<String, (Vec<u8>, String)>) {
        let Ok(entries) = fs::read_dir(cur) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".sharlayan-verify-index.json" {
                continue;
            }
            // Any leftover `.sharlayan-staging/*`, `.part`, `.sharlayan.tmp`, or `.sharlayan-step-tx.json`
            // file IS included so the oracle fails loudly if leaked!
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let bytes = fs::read(&path).unwrap();
                let digest = sha256_hex(&bytes);
                out.insert(rel, (bytes, digest));
            }
        }
    }
    let mut map = BTreeMap::new();
    walk(root, root, &mut map);
    map
}

fn assert_trees_identical_to_oracle(actual_root: &Path, oracle_root: &Path, context: &str) {
    let actual = snapshot_tree_oracle(actual_root);
    let oracle = snapshot_tree_oracle(oracle_root);

    let actual_keys: Vec<&String> = actual.keys().collect();
    let oracle_keys: Vec<&String> = oracle.keys().collect();
    assert_eq!(
        actual_keys, oracle_keys,
        "[{context}] directory file set mismatch (check deleted files or leaked .tmp/.part files)"
    );

    for (rel, (exp_bytes, exp_sha)) in &oracle {
        let (act_bytes, act_sha) = actual.get(rel).unwrap();
        assert_eq!(
            act_sha, exp_sha,
            "[{context}] SHA-256 mismatch on file `{rel}`"
        );
        assert_eq!(
            act_bytes, exp_bytes,
            "[{context}] raw byte-for-byte mismatch on file `{rel}`"
        );
    }
}

// ============================================================================
// Synthetic RFC 3284 VCDIFF & ZIP Archive Builders for QA Fixtures
// ============================================================================

fn push_varint(out: &mut Vec<u8>, mut val: u64) {
    let mut tmp = [0u8; 10];
    let mut i = 9usize;
    tmp[i] = (val & 0x7F) as u8;
    val >>= 7;
    while val > 0 {
        i -= 1;
        tmp[i] = ((val & 0x7F) as u8) | 0x80;
        val >>= 7;
    }
    out.extend_from_slice(&tmp[i..]);
}

/// Encodes a multi-window RFC 3284 + `VCD_ADLER32` delta transforming `origin` -> `target`
/// (splitting into 32 KiB windows referencing `origin` where identical or emitting literal `ADD`s).
fn encode_multi_window_vcdiff(origin: &[u8], target: &[u8]) -> Vec<u8> {
    let mut out = vec![0xD6, 0xC3, 0xC4, 0x00, 0x00];
    let win_size = 32 * 1024;
    let mut offset = 0usize;
    while offset < target.len() {
        let end = (offset + win_size).min(target.len());
        let tgt_win = &target[offset..end];
        let src_end = end.min(origin.len());
        let has_src = offset < src_end;
        let src_slice = if has_src {
            &origin[offset..src_end]
        } else {
            &[][..]
        };

        let mut data_sec = Vec::new();
        let mut inst_sec = Vec::new();
        let mut addr_sec = Vec::new();

        // Find matching prefix with corresponding origin window to exercise `COPY` + `ADD` together!
        let common_prefix = src_slice
            .iter()
            .zip(tgt_win.iter())
            .take_while(|(a, b)| a == b)
            .count();
        if common_prefix >= 16 {
            inst_sec.push(19); // COPY(size=0, mode=0 VCD_SELF)
            push_varint(&mut inst_sec, common_prefix as u64);
            push_varint(&mut addr_sec, 0);
        }
        let rem_start = if common_prefix >= 16 { common_prefix } else { 0 };
        let rem = &tgt_win[rem_start..];
        if !rem.is_empty() {
            inst_sec.push(1); // ADD(size=0)
            push_varint(&mut inst_sec, rem.len() as u64);
            data_sec.extend_from_slice(rem);
        }

        let mut delta_enc = Vec::new();
        push_varint(&mut delta_enc, tgt_win.len() as u64);
        delta_enc.push(0x00);
        push_varint(&mut delta_enc, data_sec.len() as u64);
        push_varint(&mut delta_enc, inst_sec.len() as u64);
        push_varint(&mut delta_enc, addr_sec.len() as u64);
        let adler = adler2::adler32_slice(tgt_win);
        delta_enc.extend_from_slice(&adler.to_be_bytes());
        delta_enc.extend_from_slice(&data_sec);
        delta_enc.extend_from_slice(&inst_sec);
        delta_enc.extend_from_slice(&addr_sec);

        let win_ind = if has_src { 0x01 | 0x04 } else { 0x04 };
        out.push(win_ind);
        if has_src {
            push_varint(&mut out, src_slice.len() as u64);
            push_varint(&mut out, offset as u64);
        }
        push_varint(&mut out, delta_enc.len() as u64);
        out.extend_from_slice(&delta_enc);

        offset = end;
    }
    out
}

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();
    for &(name, data) in entries {
        let local_off = out.len() as u32;
        let mut crc_h = Crc32Hasher::new();
        crc_h.update(data);
        let crc = crc_h.finalize();

        let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(data).unwrap();
        let comp = enc.finish().unwrap();

        let nb = name.as_bytes();
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(nb);
        out.extend_from_slice(&comp);

        cd.extend_from_slice(b"PK\x01\x02");
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&8u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&local_off.to_le_bytes());
        cd.extend_from_slice(nb);
    }
    let cd_off = out.len() as u32;
    out.extend_from_slice(&cd);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

// ============================================================================
// In-Process Mock Shengqu V3 CDN HTTP Server (Auth + Range 206 + Fault Drop)
// ============================================================================

struct MockV3CdnServer {
    base_url: String,
    stop: Arc<AtomicBool>,
    range_206_hits: Arc<Mutex<usize>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Drop for MockV3CdnServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_mock_cdn_conn(
    stream: &mut TcpStream,
    unsigned_routes: &HashMap<String, Vec<u8>>,
    signed_routes: &HashMap<String, Vec<u8>>,
    drop_once_paths: &HashSet<String>,
    dropped_already: &Arc<Mutex<HashSet<String>>>,
    range_206_hits: &Arc<Mutex<usize>>,
) {
    let mut req_buf = [0u8; 8192];
    let mut read_total = 0usize;
    loop {
        match stream.read(&mut req_buf[read_total..]) {
            Ok(0) => return,
            Ok(n) => {
                read_total += n;
                if req_buf[..read_total]
                    .windows(4)
                    .any(|w| w == b"\r\n\r\n")
                    || read_total == req_buf.len()
                {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let req_text = String::from_utf8_lossy(&req_buf[..read_total]);
    let mut lines = req_text.lines();
    let Some(first_line) = lines.next() else {
        return;
    };
    let mut parts = first_line.split_whitespace();
    let _method = parts.next().unwrap_or("");
    let raw_path = parts.next().unwrap_or("/");

    let mut referer_hdr = String::new();
    let mut range_start: Option<usize> = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let k_low = k.trim().to_ascii_lowercase();
            let v_trim = v.trim();
            if k_low == "referer" {
                referer_hdr = v_trim.to_string();
            } else if k_low == "range" {
                if let Some(rest) = v_trim.strip_prefix("bytes=") {
                    if let Some(num_str) = rest.strip_suffix('-') {
                        range_start = num_str.parse::<usize>().ok();
                    }
                }
            }
        }
    }

    // 1. Check unsigned metadata routes first
    let (canonical_path, payload) = if let Some(body) = unsigned_routes.get(raw_path) {
        (raw_path.to_string(), body.as_slice())
    } else {
        // 2. Verify Type-2 anti-leech signature: `/<32-hex-md5>/<hex_ts><real_path>`
        let trimmed = raw_path.trim_start_matches('/');
        let Some((sig, after_sig)) = trimmed.split_once('/') else {
            let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
            return;
        };
        let Some((hex_ts, real_rel)) = after_sig.split_once('/') else {
            let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
            return;
        };
        let real_path = format!("/{real_rel}");
        let expected_sig = Md5Hasher::digest_lower_hex(
            format!("{TEST_CDN_KEY}{real_path}{hex_ts}").as_bytes(),
        );
        if sig != expected_sig || referer_hdr != TEST_REFERER {
            let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
            return;
        }
        let Some(body) = signed_routes.get(&real_path) else {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            return;
        };
        (real_path, body.as_slice())
    };

    // Fault injection: truncate stream halfway & slam TCP socket shut on very first request!
    if drop_once_paths.contains(&canonical_path)
        && dropped_already
            .lock()
            .unwrap()
            .insert(canonical_path.clone())
    {
        let half = (payload.len() / 2).max(1);
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let _ = stream.write_all(hdr.as_bytes());
        let _ = stream.write_all(&payload[..half]);
        let _ = stream.flush();
        return; // Abrupt EOF before Content-Length!
    }

    if let Some(start) = range_start {
        if start < payload.len() {
            *range_206_hits.lock().unwrap() += 1;
            let slice = &payload[start..];
            let hdr = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                start,
                payload.len() - 1,
                payload.len(),
                slice.len()
            );
            let _ = stream.write_all(hdr.as_bytes());
            let _ = stream.write_all(slice);
            return;
        }
    }

    let hdr = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(payload);
}

#[test]
fn mock_cdn_zero_to_full_install_with_range_resume_and_multi_hop_patch_oracle() {
    let base_dir = PathBuf::from(format!(
        "/tmp/sharlayan-qa-e2e-cdn-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base_dir);
    fs::create_dir_all(&base_dir).unwrap();

    // ------------------------------------------------------------------------
    // 1. Build Ground-Truth Oracles for V1 (`0.0.0.1`), V2 (`0.0.0.2`), V3 (`0.0.0.3`)
    // ------------------------------------------------------------------------
    let oracle_v1 = base_dir.join("oracle_v1");
    let oracle_v3 = base_dir.join("oracle_v3");

    let v1_exe = deterministic_bytes(0x1001, 96 * 1024);
    let v1_dat0 = deterministic_bytes(0x2001, 160 * 1024);
    let v1_obsolete = b"legacy_v1_shader_cache".to_vec();
    let v1_ver = b"2026.10.01.0000.0000".to_vec();
    let v1_xml = r#"<?xmlversion="1.0"encoding="utf-8"?><Root><zone100001900_8847_v3>{"product_name":"zone100001900_8847_v3","version":{"v":"0.0.0.1","view":"2026.10.01.0000.0000_7.50"}}</zone100001900_8847_v3></Root>"#.as_bytes().to_vec();

    fs::create_dir_all(oracle_v1.join("game/sqpack/ffxiv")).unwrap();
    fs::write(oracle_v1.join("game/ffxiv_dx11.exe"), &v1_exe).unwrap();
    fs::write(
        oracle_v1.join("game/sqpack/ffxiv/0a0000.win32.dat0"),
        &v1_dat0,
    )
    .unwrap();
    fs::write(oracle_v1.join("game/legacy.tmp"), &v1_obsolete).unwrap();
    fs::write(oracle_v1.join("game/ffxivgame.ver"), &v1_ver).unwrap();
    fs::write(oracle_v1.join("game/LocalVersion3.xml"), &v1_xml).unwrap();

    // V2 intermediate state (`0.0.0.2`): `0a0000.win32.dat0` mutated, `legacy.tmp` deleted, `new_v2.index` added
    let mut v2_dat0 = v1_dat0[..64 * 1024].to_vec();
    v2_dat0.extend_from_slice(&deterministic_bytes(0x2002, 112 * 1024));
    let v2_index = deterministic_bytes(0x3002, 24 * 1024);
    let v2_ver = b"2026.11.01.0000.0000".to_vec();

    // V3 final target (`0.0.0.3`): `ffxiv_dx11.exe` patched, `0a0000.win32.dat0` patched again, `empty.lock` created
    let mut v3_exe = v1_exe[..32 * 1024].to_vec();
    v3_exe.extend_from_slice(&deterministic_bytes(0x1003, 72 * 1024));
    let mut v3_dat0 = v2_dat0[..96 * 1024].to_vec();
    v3_dat0.extend_from_slice(&deterministic_bytes(0x2003, 96 * 1024));
    let v3_ver = b"2026.12.01.0000.0000".to_vec();
    let v3_xml = r#"<?xmlversion="1.0"encoding="utf-8"?><Root><zone100001900_8847_v3>{"product_name":"zone100001900_8847_v3","version":{"v":"0.0.0.3","view":"2026.12.01.0000.0000_7.58"}}</zone100001900_8847_v3></Root>"#.as_bytes().to_vec();

    fs::create_dir_all(oracle_v3.join("game/sqpack/ffxiv")).unwrap();
    fs::write(oracle_v3.join("game/ffxiv_dx11.exe"), &v3_exe).unwrap();
    fs::write(
        oracle_v3.join("game/sqpack/ffxiv/0a0000.win32.dat0"),
        &v3_dat0,
    )
    .unwrap();
    fs::write(oracle_v3.join("game/sqpack/ffxiv/new_v2.index"), &v2_index).unwrap();
    fs::write(oracle_v3.join("game/empty.lock"), b"").unwrap();
    fs::write(oracle_v3.join("game/ffxivgame.ver"), &v3_ver).unwrap();
    fs::write(oracle_v3.join("game/LocalVersion3.xml"), &v3_xml).unwrap();

    // ------------------------------------------------------------------------
    // 2. Construct Patch ZIPs (Step 1: 0.0.0.1 -> 0.0.0.2, Step 2: 0.0.0.2 -> 0.0.0.3)
    // ------------------------------------------------------------------------
    let delta_dat0_1_2 = encode_multi_window_vcdiff(&v1_dat0, &v2_dat0);
    let delta_ver_1_2 = encode_multi_window_vcdiff(&v1_ver, &v2_ver);
    let xml_1_2 = format!(
        r#"<XMLROOT>
<NewPathInfo><NewPathSubItem Key="game\sqpack\ffxiv\new_v2.index" Value="Pkg\game\sqpack\ffxiv\new_v2.index"/></NewPathInfo>
<NewMD5Info><NewMD5SubItem Key="game\sqpack\ffxiv\new_v2.index" Value="{}"/></NewMD5Info>
<DeltaPathInfo>
  <DeltaPathSubItem Key="game\sqpack\ffxiv\0a0000.win32.dat0" Value="Pkg\dat0.delta"/>
  <DeltaPathSubItem Key="game\ffxivgame.ver" Value="Pkg\ver.delta"/>
</DeltaPathInfo>
<OriginMD5Info>
  <OriginMD5SubItem Key="game\sqpack\ffxiv\0a0000.win32.dat0" Value="{}"/>
  <OriginMD5SubItem Key="game\ffxivgame.ver" Value="{}"/>
</OriginMD5Info>
<ResultMD5Info>
  <ResultMD5SubItem Key="game\sqpack\ffxiv\0a0000.win32.dat0" Value="{}"/>
  <ResultMD5SubItem Key="game\ffxivgame.ver" Value="{}"/>
</ResultMD5Info>
<DelPathInfo><DelPathSubItem Key="game\legacy.tmp" Value="game\legacy.tmp"/></DelPathInfo>
</XMLROOT>"#,
        Md5Hasher::digest_upper_hex(&v2_index),
        Md5Hasher::digest_upper_hex(&v1_dat0),
        Md5Hasher::digest_upper_hex(&v1_ver),
        Md5Hasher::digest_upper_hex(&v2_dat0),
        Md5Hasher::digest_upper_hex(&v2_ver),
    );
    let zip_1_2 = build_zip(&[
        ("patch_delta_direct.dat", xml_1_2.as_bytes()),
        ("Pkg\\game\\sqpack\\ffxiv\\new_v2.index", &v2_index),
        ("Pkg\\dat0.delta", &delta_dat0_1_2),
        ("Pkg\\ver.delta", &delta_ver_1_2),
    ]);

    let delta_exe_2_3 = encode_multi_window_vcdiff(&v1_exe, &v3_exe);
    let delta_dat0_2_3 = encode_multi_window_vcdiff(&v2_dat0, &v3_dat0);
    let delta_ver_2_3 = encode_multi_window_vcdiff(&v2_ver, &v3_ver);
    let xml_2_3 = format!(
        r#"<XMLROOT>
<DeltaPathInfo>
  <DeltaPathSubItem Key="game\ffxiv_dx11.exe" Value="Pkg\exe.delta"/>
  <DeltaPathSubItem Key="game\sqpack\ffxiv\0a0000.win32.dat0" Value="Pkg\dat0.delta"/>
  <DeltaPathSubItem Key="game\ffxivgame.ver" Value="Pkg\ver.delta"/>
</DeltaPathInfo>
<OriginMD5Info>
  <OriginMD5SubItem Key="game\ffxiv_dx11.exe" Value="{}"/>
  <OriginMD5SubItem Key="game\sqpack\ffxiv\0a0000.win32.dat0" Value="{}"/>
  <OriginMD5SubItem Key="game\ffxivgame.ver" Value="{}"/>
</OriginMD5Info>
<ResultMD5Info>
  <ResultMD5SubItem Key="game\ffxiv_dx11.exe" Value="{}"/>
  <ResultMD5SubItem Key="game\sqpack\ffxiv\0a0000.win32.dat0" Value="{}"/>
  <ResultMD5SubItem Key="game\ffxivgame.ver" Value="{}"/>
</ResultMD5Info>
<EmptyPathInfo><EmptyPathSubItem Key="game\empty.lock" Value="game\empty.lock"/></EmptyPathInfo>
</XMLROOT>"#,
        Md5Hasher::digest_upper_hex(&v1_exe),
        Md5Hasher::digest_upper_hex(&v2_dat0),
        Md5Hasher::digest_upper_hex(&v2_ver),
        Md5Hasher::digest_upper_hex(&v3_exe),
        Md5Hasher::digest_upper_hex(&v3_dat0),
        Md5Hasher::digest_upper_hex(&v3_ver),
    );
    let zip_2_3 = build_zip(&[
        ("patch_delta_direct.dat", xml_2_3.as_bytes()),
        ("Pkg\\exe.delta", &delta_exe_2_3),
        ("Pkg\\dat0.delta", &delta_dat0_2_3),
        ("Pkg\\ver.delta", &delta_ver_2_3),
    ]);

    // ------------------------------------------------------------------------
    // 3. Spin up Mock V3 CDN serving both V1 full install, patch chain, and V3 repair!
    // ------------------------------------------------------------------------
    let dummy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port_probe = dummy_listener.local_addr().unwrap().port();
    drop(dummy_listener);
    let _ = port_probe;

    // We populate routes using relative paths, then bind the server and construct manifests with its base_url!
    // Let's use a 2-phase setup or shared Arc map? Easier: bind listener directly or pass placeholder!
    // Actually we can build apppc paths because `build_apppc_file_url` only appends to `apppc_base_url`!
    let register_apppc = |routes: &mut HashMap<String, Vec<u8>>,
                          prefix: &str,
                          ver: &str,
                          rel_norm: &str,
                          data: &[u8]| {
        let full_u = build_apppc_file_url(&format!("http://mock{prefix}"), CN_GAME_APP_ID, ver, rel_norm);
        let path_only = full_u.strip_prefix("http://mock").unwrap().to_string();
        routes.insert(path_only, data.to_vec());
    };

    let mut signed_routes = HashMap::new();
    // V1 full install `apppc/v1` files
    register_apppc(&mut signed_routes, "/apppc/v1", "0.0.0.1", "game/ffxiv_dx11.exe", &v1_exe);
    register_apppc(
        &mut signed_routes,
        "/apppc/v1",
        "0.0.0.1",
        "game/sqpack/ffxiv/0a0000.win32.dat0",
        &v1_dat0,
    );
    register_apppc(&mut signed_routes, "/apppc/v1", "0.0.0.1", "game/legacy.tmp", &v1_obsolete);
    register_apppc(&mut signed_routes, "/apppc/v1", "0.0.0.1", "game/ffxivgame.ver", &v1_ver);

    // V3 repair `apppc/v3` files
    register_apppc(&mut signed_routes, "/apppc/v3", "0.0.0.3", "game/ffxiv_dx11.exe", &v3_exe);
    register_apppc(
        &mut signed_routes,
        "/apppc/v3",
        "0.0.0.3",
        "game/sqpack/ffxiv/0a0000.win32.dat0",
        &v3_dat0,
    );
    register_apppc(
        &mut signed_routes,
        "/apppc/v3",
        "0.0.0.3",
        "game/sqpack/ffxiv/new_v2.index",
        &v2_index,
    );
    register_apppc(&mut signed_routes, "/apppc/v3", "0.0.0.3", "game/empty.lock", b"");
    register_apppc(&mut signed_routes, "/apppc/v3", "0.0.0.3", "game/ffxivgame.ver", &v3_ver);

    // Patch ZIPs
    signed_routes.insert("/patches/1_2.zip".to_string(), zip_1_2.clone());
    signed_routes.insert("/patches/2_3.zip".to_string(), zip_2_3.clone());

    // Inject mid-stream TCP drop on `v1` dat0 AND `1_2.zip` to force HTTP `206 Range` resume!
    let mut drop_once = HashSet::new();
    let v1_dat0_path = build_apppc_file_url("http://mock/apppc/v1", CN_GAME_APP_ID, "0.0.0.1", "game/sqpack/ffxiv/0a0000.win32.dat0")
        .strip_prefix("http://mock")
        .unwrap()
        .to_string();
    drop_once.insert(v1_dat0_path);
    drop_once.insert("/patches/1_2.zip".to_string());

    // Start server with shared dynamic maps? Even simpler: bind port first, or put FileList JSONs after knowing port!
    // Wait: in `FileList.dat`, `baseUrl` needs `http://127.0.0.1:<port>`. Let's pre-bind or use a tiny helper!
    // Look: if we start a small `Arc<Mutex<HashMap>>` or just bind port in `start_with_builder`!
    // Let's write a 5-line `build_routes_for_origin` closure!
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    // Note: small race if dropping listener; instead let's put `baseUrl` directly into `MockV3CdnServer::start_with_factory`!
    let server = start_mock_cdn_with_origin(signed_routes, drop_once, |origin| {
        let fl_1_2 = serde_json::json!({
            "baseUrl": origin,
            "backupBaseUrl": origin,
            "fileList": [{
                "url": "patches/1_2.zip",
                "md5": Md5Hasher::digest_upper_hex(&zip_1_2),
                "size": zip_1_2.len()
            }]
        })
        .to_string()
        .into_bytes();

        let fl_2_3 = serde_json::json!({
            "baseUrl": origin,
            "backupBaseUrl": origin,
            "fileList": [{
                "url": "patches/2_3.zip",
                "md5": Md5Hasher::digest_upper_hex(&zip_2_3),
                "size": zip_2_3.len()
            }]
        })
        .to_string()
        .into_bytes();

        let all_files_v1 = format!(
            "{origin}/apppc/v1|{CN_GAME_APP_ID}|0.0.0.1\r\n\
             game\\ffxiv_dx11.exe|{}|{}\r\n\
             game\\sqpack\\ffxiv\\0a0000.win32.dat0|{}|{}\r\n\
             game\\legacy.tmp|{}|{}\r\n\
             game\\ffxivgame.ver|{}|{}\r\n",
            v1_exe.len(),
            Md5Hasher::digest_upper_hex(&v1_exe),
            v1_dat0.len(),
            Md5Hasher::digest_upper_hex(&v1_dat0),
            v1_obsolete.len(),
            Md5Hasher::digest_upper_hex(&v1_obsolete),
            v1_ver.len(),
            Md5Hasher::digest_upper_hex(&v1_ver),
        )
        .into_bytes();

        let all_files_v3 = format!(
            "{origin}/apppc/v3|{CN_GAME_APP_ID}|0.0.0.3\r\n\
             game\\ffxiv_dx11.exe|{}|{}\r\n\
             game\\sqpack\\ffxiv\\0a0000.win32.dat0|{}|{}\r\n\
             game\\sqpack\\ffxiv\\new_v2.index|{}|{}\r\n\
             game\\empty.lock|0|{}\r\n\
             game\\ffxivgame.ver|{}|{}\r\n",
            v3_exe.len(),
            Md5Hasher::digest_upper_hex(&v3_exe),
            v3_dat0.len(),
            Md5Hasher::digest_upper_hex(&v3_dat0),
            v2_index.len(),
            Md5Hasher::digest_upper_hex(&v2_index),
            Md5Hasher::digest_upper_hex(b""),
            v3_ver.len(),
            Md5Hasher::digest_upper_hex(&v3_ver),
        )
        .into_bytes();

        let mut unsigned = HashMap::new();
        unsigned.insert("/v1/client_all_files_list.dat".to_string(), all_files_v1);
        unsigned.insert("/v1/LocalVersion3.xml".to_string(), v1_xml.clone());
        unsigned.insert("/v3/client_all_files_list.dat".to_string(), all_files_v3);
        let mut extra_signed = HashMap::new();
        extra_signed.insert("/patches/fl_1_2.dat".to_string(), fl_1_2);
        extra_signed.insert("/patches/fl_2_3.dat".to_string(), fl_2_3);
        (unsigned, extra_signed)
    });
    let _ = port;

    let signer = CdnAuthSigner::new_for_testing(2, TEST_CDN_KEY, TEST_REFERER);
    let agent = build_patch_http_agent();

    // ------------------------------------------------------------------------
    // Phase A: Zero-to-Full Install (`0.0.0.1`) with mid-download fault + Range 206 resume!
    // ------------------------------------------------------------------------
    let work_nvme = base_dir.join("work_nvme");
    let nvme_policy = IoSchedulePolicy::from_storage_kind(StorageKind::NvmeSsd, &work_nvme, 4);
    let mut v_idx_nvme = VerifyIndex::default();
    let idx_nvme_path = base_dir.join("nvme_index.json");
    let control = DownloadControl::new(0);

    // Pass empty backup URL on attempt 1 so the injected mid-stream TCP drop surfaces directly,
    // then retry to prove `.part` HTTP 206 Range resume!
    let v1_manifest_url = format!("{}/v1/client_all_files_list.dat", server.base_url);
    let v1_tpl_url = format!("{}/v1/LocalVersion3.xml", server.base_url);

    let first_install_err = install_cn_client_from_endpoints(
        &agent,
        &v1_manifest_url,
        "",
        &v1_tpl_url,
        "",
        Some(&signer),
        &work_nvme,
        &nvme_policy,
        &mut v_idx_nvme,
        Some(&idx_nvme_path),
        &control,
        |_| {},
        |_| {},
    )
    .expect_err("first install attempt must fail on injected mid-stream TCP drop");
    assert!(
        first_install_err.contains("network read error")
            || first_install_err.contains("size mismatch")
            || first_install_err.contains("download"),
        "unexpected injected drop error: {first_install_err}"
    );

    let install_res = install_cn_client_from_endpoints(
        &agent,
        &v1_manifest_url,
        &v1_manifest_url,
        &v1_tpl_url,
        &v1_tpl_url,
        Some(&signer),
        &work_nvme,
        &nvme_policy,
        &mut v_idx_nvme,
        Some(&idx_nvme_path),
        &control,
        |_| {},
        |_| {},
    )
    .expect("resumed install after TCP drop must succeed via HTTP 206 Range");
    assert_eq!(install_res.1, "0.0.0.1");
    assert!(
        *server.range_206_hits.lock().unwrap() >= 1,
        "expected HTTP 206 Partial Content Range resume after injected TCP drop"
    );
    assert_trees_identical_to_oracle(&work_nvme, &oracle_v1, "Zero-to-Full V1 Install");

    // ------------------------------------------------------------------------
    // Phase B: Multi-Hop Patch (`0.0.0.1 -> 0.0.0.2 -> 0.0.0.3`) + Crash Recovery + SD Parity
    // ------------------------------------------------------------------------
    let fl_1_2_bytes = server_fetch_raw_fl(&zip_1_2, &server.base_url, "patches/1_2.zip");
    let fl_2_3_bytes = server_fetch_raw_fl(&zip_2_3, &server.base_url, "patches/2_3.zip");

    let edges = vec![
        PatchEdge {
            name: "1_to_2".into(),
            from: "0.0.0.1".into(),
            to: "0.0.0.2".into(),
            version_view: "2026.11.01.0000.0000_7.55".into(),
            file_list_url: "patches/fl_1_2.dat".into(),
            md5: Md5Hasher::digest_upper_hex(&fl_1_2_bytes),
        },
        PatchEdge {
            name: "2_to_3".into(),
            from: "0.0.0.2".into(),
            to: "0.0.0.3".into(),
            version_view: "2026.12.01.0000.0000_7.58".into(),
            file_list_url: "patches/fl_2_3.dat".into(),
            md5: Md5Hasher::digest_upper_hex(&fl_2_3_bytes),
        },
    ];
    let steps: Vec<PatchEdge> = plan_shortest_patch_chain("0.0.0.1", "0.0.0.3", &edges)
        .unwrap()
        .into_iter()
        .cloned()
        .collect();
    assert_eq!(steps.len(), 2);

    let plan = PatchUpdatePlan {
        local_v3_version: "0.0.0.1".into(),
        local_display_version: "2026.10.01.0000.0000_7.50".into(),
        target_v3_version: "0.0.0.3".into(),
        base_url: server.base_url.clone(),
        backup_base_url: server.base_url.clone(),
        steps,
    };

    // Prepare a second client `work_crash_sd` simulating a mid-apply crash on RemovableFlash (SD card):
    // `0a0000.win32.dat0` was already hydrated to `v2_dat0`, while `ffxivgame.ver` & `LocalVersion3.xml`
    // are still at `0.0.0.1`!
    let work_crash_sd = base_dir.join("work_crash_sd");
    copy_dir_all(&work_nvme, &work_crash_sd);
    fs::write(
        work_crash_sd.join("game/sqpack/ffxiv/0a0000.win32.dat0"),
        &v2_dat0,
    )
    .unwrap();

    // Prepare `work_flash_relay`: another pristine V1 copy, hydrated only by the Better one-way
    // SSD relay run (Phase B2 below), never by the crash-resume flow.
    let work_flash_relay = base_dir.join("work_flash_relay");
    copy_dir_all(&work_nvme, &work_flash_relay);

    // Run normal multi-hop update on NVMe policy (retrying once across injected `1_2.zip` TCP drop)
    let mut plan_no_backup = plan.clone();
    plan_no_backup.backup_base_url.clear();
    // Note: `fl_dat` inside Mock CDN had `backupBaseUrl = origin`, so `download_file_resumable` may
    // recover on backup in-call OR return Err; either way `range_206_hits` must increment!
    let range_before_patch = *server.range_206_hits.lock().unwrap();
    if execute_cn_update_plan_with_signer(
        &agent,
        &work_nvme,
        &plan_no_backup,
        &nvme_policy,
        &mut v_idx_nvme,
        &control,
        Some(&signer),
        &mut |_| {},
        |_| {},
    )
    .is_err()
    {
        execute_cn_update_plan_with_signer(
            &agent,
            &work_nvme,
            &plan,
            &nvme_policy,
            &mut v_idx_nvme,
            &control,
            Some(&signer),
            &mut |_| {},
            |_| {},
        )
        .expect("resumed patch download after TCP drop must succeed");
    }
    assert!(
        *server.range_206_hits.lock().unwrap() > range_before_patch,
        "injected patch TCP drop must trigger HTTP 206 Range resume"
    );
    assert!(
        !nvme_policy.staging_dir.exists()
            || fs::read_dir(&nvme_policy.staging_dir)
                .map(|mut it| it.next().is_none())
                .unwrap_or(true),
        "staging directory must have zero leftover .zip/.part files after hydration!"
    );
    assert_trees_identical_to_oracle(&work_nvme, &oracle_v3, "Multi-Hop Patch NVMe -> V3");

    // Run crash-recovery update on RemovableFlash policy (`sdcard_direct_write = true`)
    let sd_policy = IoSchedulePolicy::from_storage_kind_with_options(
        StorageKind::RemovableFlash,
        &work_crash_sd,
        4,
        true,
    );
    let mut v_idx_sd = VerifyIndex::default();
    let summaries_sd = execute_cn_update_plan_with_signer(
        &agent,
        &work_crash_sd,
        &plan,
        &sd_policy,
        &mut v_idx_sd,
        &control,
        Some(&signer),
        &mut |_| {},
        |_| {},
    )
    .expect("idempotent crash-recovery patch on SD policy must succeed");
    assert_eq!(
        summaries_sd[0].idempotent_skipped, 1,
        "already-hydrated 0a0000.win32.dat0 must be skipped idempotently"
    );
    assert!(
        !sd_policy.staging_dir.exists()
            || fs::read_dir(&sd_policy.staging_dir)
                .map(|mut it| it.next().is_none())
                .unwrap_or(true),
        "SD direct-write staging directory must have zero leftover .zip/.part files after hydration!"
    );
    assert_trees_identical_to_oracle(&work_crash_sd, &oracle_v3, "Crash-Recovery SD -> V3");

    // ------------------------------------------------------------------------
    // Phase B2: Better (`注重质量`) one-way internal-SSD relay on MicroSD (`RemovableFlash`)!
    // ------------------------------------------------------------------------
    // Stage downloads + merged relay output on a genuinely separate filesystem (`/dev/shm`
    // tmpfs); when unavailable, fall back to a same-fs staging dir where the resolver correctly
    // refuses to relay — the log assertion stays self-consistent on any host.
    let mut relay_staging =
        PathBuf::from("/dev/shm").join(format!("sharlayan-qa-relay-{}", std::process::id()));
    if !Path::new("/dev/shm").is_dir() {
        relay_staging = base_dir.join("relay_staging");
    }
    let _ = fs::remove_dir_all(&relay_staging);
    let mut flash_policy = IoSchedulePolicy::from_storage_kind_with_preference(
        StorageKind::RemovableFlash,
        &work_flash_relay,
        4,
        sharlayan_core::config::AssetMergePreference::Better,
    );
    flash_policy.staging_dir = relay_staging.clone();

    // Precompute the resolver's decision with the exact inputs the updater uses mid-run.
    let probe_target = work_flash_relay.join("game/sqpack/ffxiv/0a0000.win32.dat0");
    let expect_relay = better_ssd_relay_dir(
        &flash_policy,
        &work_flash_relay,
        &probe_target,
        fs::metadata(&probe_target).unwrap().len(),
    )
    .is_some();

    let mut flash_logs: Vec<String> = Vec::new();
    let mut v_idx_flash = VerifyIndex::default();
    let summaries_flash = execute_cn_update_plan_with_signer(
        &agent,
        &work_flash_relay,
        &plan,
        &flash_policy,
        &mut v_idx_flash,
        &control,
        Some(&signer),
        &mut |m| flash_logs.push(m.to_string()),
        |_| {},
    )
    .expect("Better MicroSD one-way SSD relay update must succeed");
    let relay_log_count = flash_logs
        .iter()
        .filter(|l| l.contains("单向 SSD 中转"))
        .count();
    println!("Better MicroSD relay e2e: expect_relay={expect_relay}, relay_logs={relay_log_count}");
    assert_eq!(summaries_flash.len(), plan.steps.len());

    assert_trees_identical_to_oracle(
        &work_flash_relay,
        &oracle_v3,
        "Better MicroSD One-Way SSD Relay -> V3",
    );
    assert!(
        !relay_staging.exists()
            || fs::read_dir(&relay_staging)
                .map(|mut it| it.next().is_none())
                .unwrap_or(true),
        "relay staging must have zero leftover .zip/.part/.merged files after hydration!"
    );
    if expect_relay {
        assert!(
            relay_log_count >= 1,
            "resolver decided relay eligibility but update logged no relay hops: {flash_logs:?}"
        );
    } else {
        assert_eq!(
            relay_log_count, 0,
            "resolver refused relay but update logged relay hops: {flash_logs:?}"
        );
    }
    let _ = fs::remove_dir_all(&relay_staging);

    let ver_v3 = CnSdoProvider
        .read_local_version(&work_nvme.join("game"))
        .unwrap();
    assert_eq!(ver_v3.internal_version, "0.0.0.3");

    // ------------------------------------------------------------------------
    // Phase C: Corrupt 1 byte + Delete 1 file -> Fast/Deep Verify -> Repair -> V3 Oracle!
    // ------------------------------------------------------------------------
    let v3_manifest_text = agent
        .get(&format!("{}/v3/client_all_files_list.dat", server.base_url))
        .call()
        .unwrap()
        .into_string()
        .unwrap();
    let remote_v3 = parse_all_files_list(&v3_manifest_text).unwrap();

    // 1. Clean Fast Verify right after hydration must hit 100% stat cache (0 bytes re-hashed!)
    let clean_fast = verify_manifest_files(
        &work_nvme,
        &remote_v3.files,
        VerifyMode::Fast,
        &nvme_policy,
        &mut v_idx_nvme,
    );
    assert!(
        clean_fast.is_clean(),
        "hydrated V3 client must pass Fast Verify with 0 issues"
    );
    assert_eq!(clean_fast.matched_via_stat_cache, remote_v3.files.len());
    assert_eq!(clean_fast.hashed_files, 0);
    assert_eq!(clean_fast.bytes_hashed, 0);

    // 2. Clean Deep Verify right after hydration must ALSO report 0 issues
    let clean_rep = verify_manifest_files(
        &work_nvme,
        &remote_v3.files,
        VerifyMode::Deep,
        &nvme_policy,
        &mut v_idx_nvme,
    );
    assert!(clean_rep.is_clean(), "hydrated V3 client must pass Deep Verify with 0 issues");

    // Tamper 1 byte of `0a0000.win32.dat0` (keeping exact same file size!) & delete `ffxiv_dx11.exe`
    let dat0_target = work_nvme.join("game/sqpack/ffxiv/0a0000.win32.dat0");
    let mut tampered = fs::read(&dat0_target).unwrap();
    tampered[4096] ^= 0xFF;
    fs::write(&dat0_target, &tampered).unwrap();
    fs::remove_file(work_nvme.join("game/ffxiv_dx11.exe")).unwrap();

    let deep_rep = verify_manifest_files(
        &work_nvme,
        &remote_v3.files,
        VerifyMode::Deep,
        &nvme_policy,
        &mut v_idx_nvme,
    );
    assert_eq!(deep_rep.issues.len(), 2, "Deep Verify must catch both missing exe and 1-byte bitrot");

    let repaired_count = repair_cn_damaged_files_with_signer(
        &agent,
        &work_nvme,
        &remote_v3,
        &deep_rep,
        &nvme_policy,
        &mut v_idx_nvme,
        Some(&signer),
        |_| {},
    )
    .expect("single-file UTF-16LE apppc repair must succeed");
    assert_eq!(repaired_count, 2);
    assert_trees_identical_to_oracle(&work_nvme, &oracle_v3, "Post-Repair V3 Oracle");

    let _ = fs::remove_dir_all(&base_dir);
}

fn server_fetch_raw_fl(zip_bytes: &[u8], origin: &str, url_rel: &str) -> Vec<u8> {
    serde_json::json!({
        "baseUrl": origin,
        "backupBaseUrl": origin,
        "fileList": [{
            "url": url_rel,
            "md5": Md5Hasher::digest_upper_hex(zip_bytes),
            "size": zip_bytes.len()
        }]
    })
    .to_string()
    .into_bytes()
}

fn start_mock_cdn_with_origin<F>(
    mut signed_routes: HashMap<String, Vec<u8>>,
    drop_once_paths: HashSet<String>,
    build_for_origin: F,
) -> MockV3CdnServer
where
    F: FnOnce(&str) -> (HashMap<String, Vec<u8>>, HashMap<String, Vec<u8>>),
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock CDN");
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://127.0.0.1:{}", addr.port());
    let (unsigned_routes, extra_signed) = build_for_origin(&base_url);
    signed_routes.extend(extra_signed);

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let range_206_hits = Arc::new(Mutex::new(0usize));
    let hits_bg = Arc::clone(&range_206_hits);
    let dropped_already = Arc::new(Mutex::new(HashSet::<String>::new()));

    let handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                    handle_mock_cdn_conn(
                        &mut stream,
                        &unsigned_routes,
                        &signed_routes,
                        &drop_once_paths,
                        &dropped_already,
                        &hits_bg,
                    );
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    MockV3CdnServer {
        base_url,
        stop,
        range_206_hits,
        handle: Some(handle),
    }
}

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap().flatten() {
        let p = entry.path();
        let to = dst.join(entry.file_name());
        if p.is_dir() {
            copy_dir_all(&p, &to);
        } else {
            fs::copy(&p, &to).unwrap();
        }
    }
}

// ============================================================================
// Synthetic Clean-Room PE32 + MSFT TypeLib Fixture & Fake Proton Launch QA
// ============================================================================

/// Builds a 100% clean-room minimal PE32 binary embedding a valid `MSFT` `TYPELIB` resource
/// with `ISdoLoginServer` slots 7, 8 (`bRet`) and slot 9 (`token`, `sndaID`) set to `flag = 0`.
fn build_synthetic_pe32_with_msft_typelib() -> Vec<u8> {
    let tlb = build_synthetic_msft_typelib();

    // Layout:
    // 0x000..0x200: DOS + PE32 headers + 1 section header (`.rsrc`, VA=0x1000, RawPtr=0x200)
    // 0x200..     : `.rsrc` section containing 3-level resource directory + UTF-16LE "TYPELIB" + leaf data
    let rsrc_va: u32 = 0x1000;
    let rsrc_raw_ptr: usize = 0x200;

    // Inside `.rsrc`:
    // 0x00..0x18 : Level-1 directory (1 named entry -> name at 0x58, subdir at 0x18)
    // 0x18..0x30 : Level-2 directory (1 ID entry -> subdir at 0x30)
    // 0x30..0x48 : Level-3 directory (1 language entry -> data entry at 0x48)
    // 0x48..0x58 : IMAGE_RESOURCE_DATA_ENTRY (RVA = rsrc_va + 0x70, Size = tlb.len())
    // 0x58..0x70 : IMAGE_RESOURCE_DIR_STRING_U ("TYPELIB", len=7)
    // 0x70..     : MSFT TypeLib payload
    let tlb_rel_off: usize = 0x70;
    let rsrc_size = tlb_rel_off + tlb.len();
    let mut pe = vec![0u8; rsrc_raw_ptr + rsrc_size];

    // MZ header
    pe[0..2].copy_from_slice(b"MZ");
    pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());

    // PE signature & COFF header at 0x80
    let pe_off = 0x80usize;
    pe[pe_off..pe_off + 4].copy_from_slice(b"PE\0\0");
    pe[pe_off + 4..pe_off + 6].copy_from_slice(&0x014Cu16.to_le_bytes()); // i386
    pe[pe_off + 6..pe_off + 8].copy_from_slice(&1u16.to_le_bytes()); // 1 section
    pe[pe_off + 20..pe_off + 22].copy_from_slice(&0xE0u16.to_le_bytes()); // SizeOfOptionalHeader

    // OptionalHeader32 (magic = 0x10B, DataDirectory at opt_off + 96; Resource = index 2 -> +16)
    let opt_off = pe_off + 24;
    pe[opt_off..opt_off + 2].copy_from_slice(&0x010Bu16.to_le_bytes());
    let rsrc_dd = opt_off + 96 + 2 * 8;
    pe[rsrc_dd..rsrc_dd + 4].copy_from_slice(&rsrc_va.to_le_bytes());
    pe[rsrc_dd + 4..rsrc_dd + 8].copy_from_slice(&(rsrc_size as u32).to_le_bytes());

    // Section table entry 0 (`.rsrc`) at opt_off + 0xE0
    let sec_off = opt_off + 0xE0;
    pe[sec_off..sec_off + 5].copy_from_slice(b".rsrc");
    pe[sec_off + 8..sec_off + 12].copy_from_slice(&(rsrc_size as u32).to_le_bytes()); // VirtualSize
    pe[sec_off + 12..sec_off + 16].copy_from_slice(&rsrc_va.to_le_bytes()); // VirtualAddress
    pe[sec_off + 16..sec_off + 20].copy_from_slice(&(rsrc_size as u32).to_le_bytes()); // SizeOfRawData
    pe[sec_off + 20..sec_off + 24].copy_from_slice(&(rsrc_raw_ptr as u32).to_le_bytes()); // PointerToRawData

    // Populate `.rsrc`
    let b = rsrc_raw_ptr;
    // Level 1: NamedEntries = 1
    pe[b + 12..b + 14].copy_from_slice(&1u16.to_le_bytes());
    pe[b + 16..b + 20].copy_from_slice(&(0x8000_0000u32 | 0x58).to_le_bytes());
    pe[b + 20..b + 24].copy_from_slice(&(0x8000_0000u32 | 0x18).to_le_bytes());

    // Level 2 at +0x18: IdEntries = 1 -> +0x30
    pe[b + 0x18 + 14..b + 0x18 + 16].copy_from_slice(&1u16.to_le_bytes());
    pe[b + 0x18 + 16..b + 0x18 + 20].copy_from_slice(&1u32.to_le_bytes());
    pe[b + 0x18 + 20..b + 0x18 + 24].copy_from_slice(&(0x8000_0000u32 | 0x30).to_le_bytes());

    // Level 3 at +0x30: IdEntries = 1 -> data entry at +0x48
    pe[b + 0x30 + 14..b + 0x30 + 16].copy_from_slice(&1u16.to_le_bytes());
    pe[b + 0x30 + 16..b + 0x30 + 20].copy_from_slice(&0x0409u32.to_le_bytes());
    pe[b + 0x30 + 20..b + 0x30 + 24].copy_from_slice(&0x48u32.to_le_bytes());

    // Data entry at +0x48
    let leaf_rva = rsrc_va + (tlb_rel_off as u32);
    pe[b + 0x48..b + 0x4C].copy_from_slice(&leaf_rva.to_le_bytes());
    pe[b + 0x4C..b + 0x50].copy_from_slice(&(tlb.len() as u32).to_le_bytes());

    // UTF-16LE length-prefixed "TYPELIB" at +0x58
    pe[b + 0x58..b + 0x5A].copy_from_slice(&7u16.to_le_bytes());
    for (idx, u) in "TYPELIB".encode_utf16().enumerate() {
        let o = b + 0x5A + idx * 2;
        pe[o..o + 2].copy_from_slice(&u.to_le_bytes());
    }

    pe[b + tlb_rel_off..b + tlb_rel_off + tlb.len()].copy_from_slice(&tlb);
    pe
}

fn build_synthetic_msft_typelib() -> Vec<u8> {
    // Minimal Win32 MSFT TypeLib (`count = 1`, `flags = 1`) matching `patch_msft_typelib`'s layout:
    // - directory = 0x54 + 4*1 = 0x58, 15 segments * 16 bytes = 240 bytes -> ends at 0x148
    // - segment[0] (TypeInfo table): 0x150 (100 bytes -> 0x1B4)
    // - segment[5] (GUID table):     0x1C0 (32 bytes: lib GUID at +0, interface IID at +16)
    // - segment[7] (Name table):     0x1E0 (entries for "ISdoLoginServer", "bRet", "token", "sndaID")
    // - method record block:         0x260 (3 function records: slot 7 argc=3, slot 8 argc=3, slot 9 argc=2)
    let mut buf = vec![0u8; 0x380];
    buf[0..4].copy_from_slice(b"MSFT");
    buf[0x08..0x0C].copy_from_slice(&0u32.to_le_bytes()); // lib GUID offset in seg[5] = 0
    buf[0x14..0x18].copy_from_slice(&1u32.to_le_bytes()); // Win32 layout flag = 1
    buf[0x20..0x24].copy_from_slice(&1u32.to_le_bytes()); // TypeInfo count = 1

    let dir = 0x58usize;
    let set_seg = |b: &mut [u8], idx: usize, off: u32, len: u32| {
        let p = dir + idx * 16;
        b[p..p + 4].copy_from_slice(&off.to_le_bytes());
        b[p + 4..p + 8].copy_from_slice(&len.to_le_bytes());
    };
    set_seg(&mut buf, 0, 0x150, 100);
    set_seg(&mut buf, 5, 0x1C0, 32);
    set_seg(&mut buf, 7, 0x1E0, 0x80);

    // Lib GUID: d7438f4f-fea3-444c-967f-7c70f4a2d975
    let lib_guid: [u8; 16] = [
        0x4f, 0x8f, 0x43, 0xd7, 0xa3, 0xfe, 0x4c, 0x44, 0x96, 0x7f, 0x7c, 0x70, 0xf4, 0xa2, 0xd9,
        0x75,
    ];
    // Interface IID: 624f0ae9-323d-497f-89fe-43e6b29fc06f
    let iface_iid: [u8; 16] = [
        0xe9, 0x0a, 0x4f, 0x62, 0x3d, 0x32, 0x7f, 0x49, 0x89, 0xfe, 0x43, 0xe6, 0xb2, 0x9f, 0xc0,
        0x6f,
    ];
    buf[0x1C0..0x1D0].copy_from_slice(&lib_guid);
    buf[0x1D0..0x1E0].copy_from_slice(&iface_iid);

    // Name table helper at seg[7] = 0x1E0 (12-byte header + ASCII bytes; length stored at +8)
    let mut name_cur = 0usize;
    let mut add_name = |s: &str| -> u32 {
        let rel = name_cur as u32;
        let p = 0x1E0 + name_cur;
        buf[p + 8..p + 12].copy_from_slice(&(s.len() as u32).to_le_bytes());
        buf[p + 12..p + 12 + s.len()].copy_from_slice(s.as_bytes());
        name_cur += (12 + s.len() + 3) & !3;
        rel
    };
    let n_iface = add_name("ISdoLoginServer");
    let n_bret = add_name("bRet");
    let n_token = add_name("token");
    let n_sndaid = add_name("sndaID");
    let n_dummy = add_name("arg");

    // TypeInfo[0] at 0x150
    let info = 0x150usize;
    buf[info + 4..info + 8].copy_from_slice(&0x260u32.to_le_bytes()); // method block base (cursor starts at +4 = 0x264)
    buf[info + 24..info + 28].copy_from_slice(&3u32.to_le_bytes()); // func_count = 3
    buf[info + 0x2C..info + 0x30].copy_from_slice(&16u32.to_le_bytes()); // IID offset in seg[5] = 16
    buf[info + 0x34..info + 0x38].copy_from_slice(&n_iface.to_le_bytes());

    // Function records starting at 0x264:
    // Each record: header 24 bytes + `12 * argc` param entries
    let mut cur = 0x264usize;
    let write_func = |b: &mut [u8], cur: &mut usize, slot: u16, param_names: &[u32]| {
        let argc = param_names.len();
        let rec_size = 24 + 12 * argc;
        b[*cur..*cur + 2].copy_from_slice(&(rec_size as u16).to_le_bytes());
        b[*cur + 12..*cur + 14].copy_from_slice(&(slot * 4).to_le_bytes());
        b[*cur + 20..*cur + 22].copy_from_slice(&(argc as u16).to_le_bytes());
        for (i, &nm) in param_names.iter().enumerate() {
            let p = *cur + 24 + i * 12;
            b[p + 4..p + 8].copy_from_slice(&nm.to_le_bytes());
            b[p + 8..p + 12].copy_from_slice(&0u32.to_le_bytes()); // PARAMFLAG_NONE (unpatched!)
        }
        *cur += rec_size;
    };
    write_func(&mut buf, &mut cur, 7, &[n_dummy, n_dummy, n_bret]);
    write_func(&mut buf, &mut cur, 8, &[n_dummy, n_dummy, n_bret]);
    write_func(&mut buf, &mut cur, 9, &[n_token, n_sndaid]);

    buf
}

#[test]
fn synthetic_pe32_msft_typelib_readonly_extraction_and_fake_proton_com_launch() {
    let base = PathBuf::from(format!(
        "/tmp/sharlayan-qa-proton-com-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();

    // 1. Standalone layout: `~/.sharlayan/prefix`, `~/.sharlayan/sdo`, external `game_bin`
    let compat_data = base.join("prefix");
    let sdo_dir = base.join("sdo");
    let external_game_bin = base.join("external_ssd/game_bin");
    fs::create_dir_all(sdo_dir.join("sdologin")).unwrap();
    fs::create_dir_all(external_game_bin.join("game")).unwrap();

    let synth_pe = build_synthetic_pe32_with_msft_typelib();
    let com_exe_path = sdo_dir.join("sdologin/SdoLoginComServer.exe");
    fs::write(&com_exe_path, &synth_pe).unwrap();
    fs::write(
        external_game_bin.join("game/ffxiv_dx11.exe"),
        b"MZ_FAKE_FFXIV_DX11",
    )
    .unwrap();

    let before_sha256 = sha256_hex(&fs::read(&com_exe_path).unwrap());

    // Direct TypeLib unit verification
    let extracted = extract_pe_typelib_resource(&synth_pe).expect("extract synthetic PE TYPELIB");
    let patched = patch_msft_typelib(extracted).expect("patch 4 ISdoLoginServer out flags");
    // Re-running patch on already-patched TypeLib must be idempotent!
    let patched_again = patch_msft_typelib(&patched).expect("idempotent re-patch");
    assert_eq!(patched, patched_again);

    let tlb_dir = base.join("tlb_check");
    let tlb_file = generate_compat_typelib(&com_exe_path, &tlb_dir).unwrap();
    assert_eq!(fs::read(&tlb_file).unwrap(), patched);
    assert_eq!(
        sha256_hex(&fs::read(&com_exe_path).unwrap()),
        before_sha256,
        "Redline: SdoLoginComServer.exe must NEVER be modified!"
    );

    // 2. Assemble prefix symlinks (`drive_c/FF14/{game, sdo}`)
    let prefix_ff14 =
        assemble_prefix_ff14_symlinks(&compat_data, &external_game_bin, &sdo_dir).unwrap();

    // 3. Create Fake Sniper + Fake Proton harness to test full `launch_cn_game` lifecycle!
    let audit_log = base.join("fake_proton_audit.log");
    let fake_sniper = base.join("fake_sniper_run");
    let fake_proton_bin = base.join("fake_proton");

    // `fake_sniper_run` simply strips `--` and execs `fake_proton "$@"`
    fs::write(
        &fake_sniper,
        "#!/usr/bin/env bash\nset -euo pipefail\nif [[ \"${1:-}\" == \"--\" ]]; then shift; fi\nexec \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&fake_sniper, fs::Permissions::from_mode(0o755)).unwrap();

    let proton_script = format!(
        r#"#!/usr/bin/env bash
set -euo pipefail
VERB="${{1:-}}"
TARGET="${{2:-}}"
shift 2 || true
COMPAT="${{STEAM_COMPAT_DATA_PATH}}/pfx/drive_c/FF14Compat"

if [[ "$TARGET" == *"csc.exe"* ]]; then
    echo "CSC_INVOKED=1" >> "{audit}"
    EXE="${{COMPAT}}/SdoComBridge.exe"
    # Emit a synthetic i386 PE32 assembly with a non-empty CLR directory so the host's deep
    # `is_valid_pe_executable` check (mirroring qa.yml) accepts the fresh csc.exe output.
    head -c 512 /dev/zero > "$EXE"
    printf 'MZ'                      | dd of="$EXE" bs=1 seek=0   conv=notrunc 2>/dev/null
    printf '\200\000\000\000'        | dd of="$EXE" bs=1 seek=60  conv=notrunc 2>/dev/null
    printf 'PE\0\0'                  | dd of="$EXE" bs=1 seek=128 conv=notrunc 2>/dev/null
    printf '\114\001'                | dd of="$EXE" bs=1 seek=132 conv=notrunc 2>/dev/null
    printf '\013\001'                | dd of="$EXE" bs=1 seek=152 conv=notrunc 2>/dev/null
    printf '\000\040\000\000'        | dd of="$EXE" bs=1 seek=360 conv=notrunc 2>/dev/null
    printf '\110\000\000\000'        | dd of="$EXE" bs=1 seek=364 conv=notrunc 2>/dev/null
    exit 0
fi

if [[ "$TARGET" == *"SdoComBridge.exe"* ]]; then
    HANDOFF=""
    STATUS=""
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --handoff) HANDOFF="$2"; shift 2 ;;
            --status)  STATUS="$2"; shift 2 ;;
            *) shift ;;
        esac
    done
    H_LEAF="${{HANDOFF##*\\}}"
    S_LEAF="${{STATUS##*\\}}"
    H_HOST="${{COMPAT}}/${{H_LEAF}}"
    S_HOST="${{COMPAT}}/${{S_LEAF}}"
    MODE="$(stat -c '%a' "$H_HOST")"
    echo "HANDOFF_MODE=${{MODE}}" >> "{audit}"
    rm -f "$H_HOST"
    echo "ready" > "$S_HOST"
    sleep 0.15
    echo "delivered" > "$S_HOST"
    exit 0
fi

if [[ "$TARGET" == *"ffxiv_dx11.exe"* ]]; then
    echo "GAME_TARGET=${{TARGET}}" >> "{audit}"
    echo "GAME_ARGS=$*" >> "{audit}"
    exit 0
fi
exit 1
"#,
        audit = audit_log.display()
    );
    fs::write(&fake_proton_bin, proton_script).unwrap();
    fs::set_permissions(&fake_proton_bin, fs::Permissions::from_mode(0o755)).unwrap();

    let fake_proton = ProtonInstallation {
        steam_root: base.clone(),
        runtime_entry: fake_sniper,
        proton_name: "Proton-QA-Fake".into(),
        proton_script: fake_proton_bin,
    };

    // Pre-plant a corrupt half-written `SdoComBridge.exe` with identical `.cs` source to prove
    // `prepare_prefix_compat` rejects invalid non-PE cached binaries and forces a clean recompile!
    let pre_compat_dir = compat_data.join("pfx/drive_c/FF14Compat");
    fs::create_dir_all(&pre_compat_dir).unwrap();
    fs::write(
        pre_compat_dir.join("SdoComBridge.cs"),
        include_str!("../../../compat/SdoComBridge.cs"),
    )
    .unwrap();
    fs::write(pre_compat_dir.join("SdoComBridge.exe"), b"CORRUPT_HALF_EXE").unwrap();

    let mut launch_params = BTreeMap::new();
    launch_params.insert("AreaID".into(), "1".into());
    launch_params.insert(
        "DEV.LobbyHost01".into(),
        "ffxivlobby01.ff14.sdo.com".into(),
    );
    launch_params.insert("DEV.LobbyPort01".into(), "54994".into());
    let route = DataCenterRoute {
        id: "1".into(),
        name: "陆行鸟".into(),
        is_open: true,
        status_label: "畅通".into(),
        launch_params,
    };
    let ticket = SensitiveTicket::new(
        "ST-QA-FAKE-TICKET-9999".to_string(),
        "100009999".to_string(),
        "1".to_string(),
        "138****0000".to_string(),
    );

    let outcome = launch_cn_game(
        &fake_proton,
        &compat_data,
        &prefix_ff14,
        &route,
        &ticket,
        true,
    )
    .expect("end-to-end launch_cn_game via Fake Proton must succeed");

    assert_eq!(outcome.bridge_final_status, "delivered");
    assert_eq!(outcome.game_exit_code, Some(0));

    let audit_text = fs::read_to_string(&audit_log).unwrap();
    assert!(
        audit_text.contains("CSC_INVOKED=1"),
        "corrupt non-PE SdoComBridge.exe cache must force a clean csc.exe recompile, got:\n{audit_text}"
    );
    assert!(
        audit_text.contains("HANDOFF_MODE=600"),
        "ephemeral credential handoff file must be created with strict 0600 mode, got:\n{audit_text}"
    );
    assert!(
        audit_text.contains(r"GAME_TARGET=C:\FF14\game\ffxiv_dx11.exe"),
        "symlinked game_bin must preserve C:\\FF14\\game\\ffxiv_dx11.exe path, got:\n{audit_text}"
    );
    assert!(
        audit_text.contains("DEV.LobbyHost01=ffxivlobby01.ff14.sdo.com"),
        "game launch must forward Lobby route parameters, got:\n{audit_text}"
    );

    // Verify zero lingering handoff-*.dat or bridge-status-*.txt files!
    for entry in fs::read_dir(compat_data.join("pfx/drive_c/FF14Compat"))
        .unwrap()
        .flatten()
    {
        let fname = entry.file_name().to_string_lossy().to_string();
        assert!(
            !fname.starts_with("handoff-") && !fname.starts_with("bridge-status-"),
            "leaked ephemeral credential/status file: {fname}"
        );
    }

    // Re-verify SdoLoginComServer.exe untouched after full launch
    assert_eq!(
        sha256_hex(&fs::read(&com_exe_path).unwrap()),
        before_sha256
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn security_redline_secret_redaction_and_risk_control_classification_audit() {
    let sentinel_ticket = "SENTINEL_TICKET_SECRET_8848";
    let sentinel_snda = "SENTINEL_SNDA_ID_7749";
    let sentinel_tgt = "SENTINEL_TGT_TOKEN_6630";
    let sentinel_autokey = "SENTINEL_AUTOLOGIN_SESSION_KEY_5520";
    let sentinel_cdn_key = "SENTINEL_CDN_KEY_32BYTES_ABCDEF0";

    let ticket = SensitiveTicket::new(
        sentinel_ticket.to_string(),
        sentinel_snda.to_string(),
        "1".to_string(),
        "138****0000".to_string(),
    );
    let session = SavedAuthSession {
        tgt: sentinel_tgt.into(),
        auto_login_session_key: sentinel_autokey.into(),
        guid: "guid-1234".into(),
        account_masked: "138****0000".into(),
        updated_unix_sec: 1_760_000_000,
    };
    let signer = CdnAuthSigner::new_for_testing(2, sentinel_cdn_key, "http://ff.sdo.com");
    let signed_req = signer
        .sign_url_at("https://cdn.example.com/patch.zip", 1_760_000_000)
        .unwrap();

    let combined_debug = format!("{ticket:?} | {session:?} | {signer:?} | {signed_req:?}");
    for secret in [
        sentinel_ticket,
        sentinel_snda,
        sentinel_tgt,
        sentinel_autokey,
        sentinel_cdn_key,
    ] {
        assert!(
            !combined_debug.contains(secret),
            "SECURITY REDLINE VIOLATION: secret `{secret}` leaked in Debug output: {combined_debug}"
        );
    }

    // Verify 0600 file permissions on SavedAuthSession
    let sess_file = PathBuf::from(format!(
        "/tmp/sharlayan-qa-sess-0600-{}.json",
        std::process::id()
    ));
    let _ = fs::remove_file(&sess_file);
    session.save_private(&sess_file).unwrap();
    let mode = fs::metadata(&sess_file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    SavedAuthSession::clear_private(&sess_file).unwrap();
    assert!(!sess_file.exists());

    // Risk-control classification parity between Console & Mobile Portal
    assert!(is_cas_risk_control_error("异地登录触发风控 (code=-105)"));
    assert!(is_cas_risk_control_error("当前账号开启了登录保护需二次验证"));
    assert!(is_cas_risk_control_error("请完成滑块极验安全验证"));
    assert!(!is_cas_risk_control_error("账号或密码错误 (code=-101)"));
    assert!(!is_cas_risk_control_error("网络连接超时"));
}

#[test]
fn e2e_faster_preference_pipeline_crash_order_and_two_phase_priority_repair() {
    use sharlayan_cn::updater::{
        check_cn_update_plan_with_endpoints, execute_cn_update_plan_with_signer,
        repair_cn_damaged_files_with_signer, verify_cn_client_with_endpoints,
        verify_cn_recent_unverified_with_endpoints,
    };
    use sharlayan_core::config::AssetMergePreference;
    use sharlayan_core::patch::{
        inplace_journal_path_for, try_apply_xdelta3_inplace_with_fault, InPlaceFaultInjection,
        InPlaceMemoryBudget, InPlaceMergeLimits,
    };
    use std::os::unix::fs::MetadataExt;

    let base_dir = PathBuf::from(format!(
        "/tmp/sharlayan-qa-e2e-faster-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base_dir);
    fs::create_dir_all(&base_dir).unwrap();

    // ------------------------------------------------------------------------
    // 1. Build realistic mixed-size V1 (`0.0.0.10`) -> V2 (`0.0.0.11`) fixture:
    //    - `game/ffxiv_dx11.exe`: 64 KiB (< 16 MiB small-file guard -> MUST use AtomicCow + full MD5!)
    //    - `game/sqpack/ffxiv/040000.win32.dat0`: 16.5 MiB (>= 16 MiB production threshold -> MUST use InPlaceFast!)
    //    - `game/sqpack/ffxiv/000000.win32.dat0`: 256 KiB untouched file (remains cached in VerifyIndex!)
    // ------------------------------------------------------------------------
    let oracle_v1 = base_dir.join("oracle_v1");
    let oracle_v2 = base_dir.join("oracle_v2");
    fs::create_dir_all(oracle_v1.join("game/sqpack/ffxiv")).unwrap();
    fs::create_dir_all(oracle_v2.join("game/sqpack/ffxiv")).unwrap();

    let untouched_dat = deterministic_bytes(0xFA57_0000, 256 * 1024);
    let v1_exe = deterministic_bytes(0xFA57_0001, 64 * 1024);
    let mut v2_exe = v1_exe.clone();
    v2_exe[0..8 * 1024].copy_from_slice(&deterministic_bytes(0xFA57_0002, 8 * 1024));

    let big_len = 16 * 1024 * 1024 + 512 * 1024; // 16.5 MiB (>= 16 MiB real threshold!)
    let v1_big_dat = deterministic_bytes(0xFA57_1001, big_len);
    let mut v2_big_dat = v1_big_dat.clone();
    // Modify two 32 KiB extents + append +64 KiB at tail
    v2_big_dat[0..32 * 1024].copy_from_slice(&deterministic_bytes(0xFA57_1002, 32 * 1024));
    v2_big_dat[4 * 1024 * 1024..4 * 1024 * 1024 + 32 * 1024]
        .copy_from_slice(&deterministic_bytes(0xFA57_1003, 32 * 1024));
    v2_big_dat.extend_from_slice(&deterministic_bytes(0xFA57_1004, 64 * 1024));

    let v1_ver = b"2026.11.10.0000.0000".to_vec();
    let v2_ver = b"2026.12.10.0000.0000".to_vec();
    let v1_xml = r#"<?xmlversion="1.0"encoding="utf-8"?><Root><zone100001900_8847_v3>{"product_name":"zone100001900_8847_v3","version":{"v":"0.0.0.10","view":"2026.11.10.0000.0000_7.57"}}</zone100001900_8847_v3></Root>"#.as_bytes().to_vec();
    let v2_xml = r#"<?xmlversion="1.0"encoding="utf-8"?><Root><zone100001900_8847_v3>{"product_name":"zone100001900_8847_v3","version":{"v":"0.0.0.11","view":"2026.12.10.0000.0000_7.58"}}</zone100001900_8847_v3></Root>"#.as_bytes().to_vec();

    fs::write(oracle_v1.join("game/ffxiv_dx11.exe"), &v1_exe).unwrap();
    fs::write(oracle_v1.join("game/sqpack/ffxiv/000000.win32.dat0"), &untouched_dat).unwrap();
    fs::write(oracle_v1.join("game/sqpack/ffxiv/040000.win32.dat0"), &v1_big_dat).unwrap();
    fs::write(oracle_v1.join("game/ffxivgame.ver"), &v1_ver).unwrap();
    fs::write(oracle_v1.join("game/LocalVersion3.xml"), &v1_xml).unwrap();

    fs::write(oracle_v2.join("game/ffxiv_dx11.exe"), &v2_exe).unwrap();
    fs::write(oracle_v2.join("game/sqpack/ffxiv/000000.win32.dat0"), &untouched_dat).unwrap();
    fs::write(oracle_v2.join("game/sqpack/ffxiv/040000.win32.dat0"), &v2_big_dat).unwrap();
    fs::write(oracle_v2.join("game/ffxivgame.ver"), &v2_ver).unwrap();
    fs::write(oracle_v2.join("game/LocalVersion3.xml"), &v2_xml).unwrap();

    let delta_exe = encode_multi_window_vcdiff(&v1_exe, &v2_exe);
    let delta_big = encode_multi_window_vcdiff(&v1_big_dat, &v2_big_dat);
    let delta_ver = encode_multi_window_vcdiff(&v1_ver, &v2_ver);

    let patch_xml = format!(
        r#"<XMLROOT>
<DeltaPathInfo>
  <DeltaPathSubItem Key="game\ffxiv_dx11.exe" Value="Pkg\exe.delta"/>
  <DeltaPathSubItem Key="game\sqpack\ffxiv\040000.win32.dat0" Value="Pkg\big.delta"/>
  <DeltaPathSubItem Key="game\ffxivgame.ver" Value="Pkg\ver.delta"/>
</DeltaPathInfo>
<OriginMD5Info>
  <OriginMD5SubItem Key="game\ffxiv_dx11.exe" Value="{}"/>
  <OriginMD5SubItem Key="game\sqpack\ffxiv\040000.win32.dat0" Value="{}"/>
  <OriginMD5SubItem Key="game\ffxivgame.ver" Value="{}"/>
</OriginMD5Info>
<ResultMD5Info>
  <ResultMD5SubItem Key="game\ffxiv_dx11.exe" Value="{}"/>
  <ResultMD5SubItem Key="game\sqpack\ffxiv\040000.win32.dat0" Value="{}"/>
  <ResultMD5SubItem Key="game\ffxivgame.ver" Value="{}"/>
</ResultMD5Info>
</XMLROOT>"#,
        Md5Hasher::digest_upper_hex(&v1_exe),
        Md5Hasher::digest_upper_hex(&v1_big_dat),
        Md5Hasher::digest_upper_hex(&v1_ver),
        Md5Hasher::digest_upper_hex(&v2_exe),
        Md5Hasher::digest_upper_hex(&v2_big_dat),
        Md5Hasher::digest_upper_hex(&v2_ver),
    );
    let patch_zip = build_zip(&[
        ("patch_delta_direct.dat", patch_xml.as_bytes()),
        ("Pkg\\exe.delta", &delta_exe),
        ("Pkg\\big.delta", &delta_big),
        ("Pkg\\ver.delta", &delta_ver),
    ]);

    // Spin up Mock CDN serving `ver2.dat`, `v2v3Check.json`, signed `10_11.zip`, and `apppc/v2` repair files
    let mut signed_routes = HashMap::new();
    let register_apppc = |routes: &mut HashMap<String, Vec<u8>>, rel_norm: &str, data: &[u8]| {
        let full_u = build_apppc_file_url("http://mock/apppc/v2", CN_GAME_APP_ID, "0.0.0.11", rel_norm);
        let path_only = full_u.strip_prefix("http://mock").unwrap().to_string();
        routes.insert(path_only, data.to_vec());
    };
    register_apppc(&mut signed_routes, "game/ffxiv_dx11.exe", &v2_exe);
    register_apppc(&mut signed_routes, "game/sqpack/ffxiv/000000.win32.dat0", &untouched_dat);
    register_apppc(&mut signed_routes, "game/sqpack/ffxiv/040000.win32.dat0", &v2_big_dat);
    register_apppc(&mut signed_routes, "game/ffxivgame.ver", &v2_ver);
    signed_routes.insert("/patches/10_11.zip".to_string(), patch_zip.clone());

    let server = start_mock_cdn_with_origin(signed_routes, HashSet::new(), |origin| {
        let fl_bytes = server_fetch_raw_fl(&patch_zip, origin, "patches/10_11.zip");
        let fl_md5 = Md5Hasher::digest_upper_hex(&fl_bytes);
        let ver2_json = serde_json::json!({
            "baseUrl": origin,
            "backupBaseUrl": origin,
            "areas": [{ "min": "0.0.0.1", "must": "0.0.0.11", "max": "0.0.0.11" }],
            "packages": [{
                "name": "10_to_11",
                "from": "0.0.0.10",
                "to": "0.0.0.11",
                "versionView": "2026.12.10.0000.0000_7.58",
                "fileListUrl": "patches/fl_10_11.dat",
                "md5": fl_md5
            }]
        })
        .to_string()
        .into_bytes();

        let v2v3_json = serde_json::json!({
            "2026.11.10.0000.0000": { "v": "0.0.0.10", "view": "2026.11.10.0000.0000_7.57" },
            "2026.12.10.0000.0000": { "v": "0.0.0.11", "view": "2026.12.10.0000.0000_7.58" }
        })
        .to_string()
        .into_bytes();

        let all_files_v2 = format!(
            "{origin}/apppc/v2|{CN_GAME_APP_ID}|0.0.0.11\r\n\
             game\\ffxiv_dx11.exe|{}|{}\r\n\
             game\\sqpack\\ffxiv\\000000.win32.dat0|{}|{}\r\n\
             game\\sqpack\\ffxiv\\040000.win32.dat0|{}|{}\r\n\
             game\\ffxivgame.ver|{}|{}\r\n",
            v2_exe.len(),
            Md5Hasher::digest_upper_hex(&v2_exe),
            untouched_dat.len(),
            Md5Hasher::digest_upper_hex(&untouched_dat),
            v2_big_dat.len(),
            Md5Hasher::digest_upper_hex(&v2_big_dat),
            v2_ver.len(),
            Md5Hasher::digest_upper_hex(&v2_ver),
        )
        .into_bytes();

        let mut unsigned = HashMap::new();
        unsigned.insert("/ver2.dat".to_string(), ver2_json);
        unsigned.insert("/v2v3Check.json".to_string(), v2v3_json);
        unsigned.insert("/v2/client_all_files_list.dat".to_string(), all_files_v2);
        let mut extra_signed = HashMap::new();
        extra_signed.insert("/patches/fl_10_11.dat".to_string(), fl_bytes);
        (unsigned, extra_signed)
    });

    let agent = build_patch_http_agent();
    let signer = CdnAuthSigner::new_for_testing(2, TEST_CDN_KEY, TEST_REFERER);
    let control = DownloadControl::unlimited();

    // ------------------------------------------------------------------------
    // 2. Test Invariant ③ Recovery Order:
    //    Simulate a crashed client that has BOTH:
    //    (a) a half-overwritten `040000.win32.dat0` + valid `.sharlayan-journal.tmp`, AND
    //    (b) an uncommitted `game/.sharlayan-step-tx.json` (`ffxivgame.ver` bumped to V2).
    //    `check_cn_update_plan_with_endpoints` MUST heal `.sharlayan-journal.tmp` FIRST,
    //    reconcile `step-tx` back to `0.0.0.10` SECOND, and then `Faster` apply reaches V2 Oracle!
    // ------------------------------------------------------------------------
    let work_client = base_dir.join("work_client");
    copy_dir_all(&oracle_v1, &work_client);
    let big_dat_path = work_client.join("game/sqpack/ffxiv/040000.win32.dat0");
    let exe_path = work_client.join("game/ffxiv_dx11.exe");

    // Seed warm V1 `VerifyIndex` before update
    let mut verify_index = VerifyIndex::default();
    verify_index.record_known_file(
        "game/sqpack/ffxiv/000000.win32.dat0",
        &work_client.join("game/sqpack/ffxiv/000000.win32.dat0"),
        Md5Hasher::digest_upper_hex(&untouched_dat),
    );
    verify_index.record_known_file(
        "game/sqpack/ffxiv/040000.win32.dat0",
        &big_dat_path,
        Md5Hasher::digest_upper_hex(&v1_big_dat),
    );
    verify_index.record_known_file(
        "game/ffxiv_dx11.exe",
        &exe_path,
        Md5Hasher::digest_upper_hex(&v1_exe),
    );

    // Inject mid-overwrite crash on `040000.win32.dat0` + uncommitted `step-tx` journal!
    let crash_err = try_apply_xdelta3_inplace_with_fault(
        &big_dat_path,
        std::io::Cursor::new(&delta_big),
        &InPlaceMergeLimits::for_storage_kind(StorageKind::RemovableFlash),
        &InPlaceMemoryBudget::default(),
        InPlaceFaultInjection::AbortMidTargetOverwrite,
        |_| {},
    )
    .unwrap_err();
    assert!(crash_err.contains("AbortMidTargetOverwrite"));
    assert!(inplace_journal_path_for(&big_dat_path).exists());
    assert_ne!(sha256_hex(&fs::read(&big_dat_path).unwrap()), sha256_hex(&v1_big_dat));

    fs::write(work_client.join("game/ffxivgame.ver"), &v2_ver).unwrap();
    fs::write(
        work_client.join("game/.sharlayan-step-tx.json"),
        r#"{"from_v3":"0.0.0.10","from_view":"2026.11.10.0000.0000_7.57","to_v3":"0.0.0.11","to_view":"2026.12.10.0000.0000_7.58"}"#,
    )
    .unwrap();

    let v2v3_url = format!("{}/v2v3Check.json", server.base_url);
    let ver2_url = format!("{}/ver2.dat", server.base_url);
    let recovered_plan = check_cn_update_plan_with_endpoints(
        &agent,
        &work_client,
        &v2v3_url,
        &v2v3_url,
        &ver2_url,
        &ver2_url,
    )
    .expect("plan check must roll back inplace journal first, then reconcile step-tx");
    assert!(
        !inplace_journal_path_for(&big_dat_path).exists(),
        "check_cn_update_plan must roll back and delete .sharlayan-journal.tmp first"
    );
    assert_eq!(
        sha256_hex(&fs::read(&big_dat_path).unwrap()),
        sha256_hex(&v1_big_dat),
        "half-overwritten 040000.win32.dat0 must be restored to V1 before planning"
    );
    assert_eq!(recovered_plan.local_v3_version, "0.0.0.10");
    assert_eq!(recovered_plan.steps.len(), 1);

    // Restore `ffxivgame.ver` to V1 (or let deferred marker apply; `ver.delta` expects V1 origin!)
    fs::write(work_client.join("game/ffxivgame.ver"), &v1_ver).unwrap();

    // ------------------------------------------------------------------------
    // 3. Execute Update under `AssetMergePreference::Faster` (`注重速度`) on RemovableFlash!
    // ------------------------------------------------------------------------
    let big_ino_before = fs::metadata(&big_dat_path).unwrap().ino();
    let faster_policy = IoSchedulePolicy::from_storage_kind_with_preference(
        StorageKind::RemovableFlash,
        &work_client,
        4,
        AssetMergePreference::Faster,
    );
    let summaries = execute_cn_update_plan_with_signer(
        &agent,
        &work_client,
        &recovered_plan,
        &faster_policy,
        &mut verify_index,
        &control,
        Some(&signer),
        &mut |_| {},
        |_| {},
    )
    .expect("Faster in-place update must succeed");

    assert_eq!(summaries.len(), 1);
    assert_eq!(
        summaries[0].inplace_applied, 1,
        "16.5 MiB 040000.win32.dat0 must apply via InPlaceFast"
    );
    assert_eq!(
        summaries[0].inplace_cow_fallbacks, 1,
        "64 KiB ffxiv_dx11.exe (< 16 MiB) must fall back to AtomicCow + full MD5"
    );
    assert_eq!(
        fs::metadata(&big_dat_path).unwrap().ino(),
        big_ino_before,
        "16.5 MiB .dat must preserve inode in-place"
    );
    assert_trees_identical_to_oracle(&work_client, &oracle_v2, "Faster Preference Update -> V2");

    // Verify single-file `VerifyIndex` mutual-exclusion invariants:
    assert!(
        !verify_index.contains_verified("game/sqpack/ffxiv/040000.win32.dat0"),
        "MD5-skipped in-place file MUST be evicted from verified entries!"
    );
    assert!(
        verify_index.contains_verified("game/ffxiv_dx11.exe"),
        "small CoW-verified .exe MUST be recorded in VerifyIndex verified entries"
    );
    assert_eq!(verify_index.recent_unverified_len(), 1);
    assert!(verify_index.has_recent_unverified("game/sqpack/ffxiv/040000.win32.dat0"));
    assert_eq!(
        verify_index
            .get_recent_unverified("game/sqpack/ffxiv/040000.win32.dat0")
            .unwrap()
            .to_v3,
        "0.0.0.11"
    );

    // ------------------------------------------------------------------------
    // 4. Two-Phase Priority Rollback Repair (`Phase 1 快速定向回溯`):
    //    Inject 1-byte corruption into `040000.win32.dat0`, run Phase 1 targeted check ->
    //    hashes ONLY `1` file (the recent unverified `.dat`, NOT `000000.win32.dat0` or `exe`!),
    //    repairs it via signed `apppc`, and atomically promotes it inside `VerifyIndex`!
    // ------------------------------------------------------------------------
    let all_files_v2_url = format!("{}/v2/client_all_files_list.dat", server.base_url);
    {
        use std::os::unix::fs::FileExt;
        let f = fs::OpenOptions::new().write(true).open(&big_dat_path).unwrap();
        f.write_all_at(&[v2_big_dat[8192] ^ 0xFF], 8192).unwrap();
    }

    let (remote_v2, p1_report) = verify_cn_recent_unverified_with_endpoints(
        &agent,
        &all_files_v2_url,
        &all_files_v2_url,
        &work_client,
        &faster_policy,
        &mut verify_index,
    )
    .expect("Phase 1 targeted verification must succeed");
    assert_eq!(
        p1_report.total_files, 1,
        "Phase 1 must ONLY scan the 1 entry in VerifyIndex::recent_unverified"
    );
    assert_eq!(p1_report.issues.len(), 1);
    assert_eq!(
        p1_report.issues[0].rel_path,
        "game/sqpack/ffxiv/040000.win32.dat0"
    );
    assert!(
        verify_index.has_recent_unverified("game/sqpack/ffxiv/040000.win32.dat0")
            && !verify_index.contains_verified("game/sqpack/ffxiv/040000.win32.dat0"),
        "damaged file must stay in recent_unverified (and out of verified entries) until repair finishes"
    );

    let repaired = repair_cn_damaged_files_with_signer(
        &agent,
        &work_client,
        &remote_v2,
        &p1_report,
        &faster_policy,
        &mut verify_index,
        Some(&signer),
        |_| {},
    )
    .expect("Phase 1 targeted single-file CDN repair must succeed");
    assert_eq!(repaired, 1);
    assert!(
        verify_index.recent_unverified_is_empty(),
        "repaired file must be cleared from recent_unverified"
    );
    assert!(
        verify_index.contains_verified("game/sqpack/ffxiv/040000.win32.dat0"),
        "repaired file must be promoted into VerifyIndex verified entries"
    );
    assert_trees_identical_to_oracle(&work_client, &oracle_v2, "Post-Phase1-Repair V2 Oracle");

    // Subsequent Fast Verify hits 100% stat cache (`0` bytes hashed across all 4 files!)
    let (_, fast_after) = verify_cn_client_with_endpoints(
        &agent,
        &all_files_v2_url,
        &all_files_v2_url,
        &work_client,
        VerifyMode::Fast,
        &faster_policy,
        &mut verify_index,
    )
    .unwrap();
    assert!(fast_after.is_clean());
    assert_eq!(fast_after.matched_via_stat_cache, 4);
    assert_eq!(fast_after.hashed_files, 0);

    let _ = fs::remove_dir_all(&base_dir);
}
