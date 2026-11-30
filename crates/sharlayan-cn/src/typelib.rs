//! Read-only PE `TYPELIB` extractor and Wine `PARAMFLAG_FOUT` compatibility generator.
//!
//! Pure-Rust equivalent of `compat/build-auth-typelib.py`: strictly reads the official
//! `SdoLoginComServer.exe` without modifying any official binary, verifies GUID and
//! `ISdoLoginServer` method signatures, and writes `SdoLoginComServer.tlb` into `FF14Compat`.

use std::fs;
use std::path::{Path, PathBuf};

pub const EXPECTED_TYPELIB_GUID: &str = "d7438f4f-fea3-444c-967f-7c70f4a2d975";
pub const EXPECTED_INTERFACE_IID: &str = "624f0ae9-323d-497f-89fe-43e6b29fc06f";

fn read_u16(buf: &[u8], off: usize) -> Result<u16, String> {
    let slice = buf
        .get(off..off + 2)
        .ok_or_else(|| format!("out-of-bounds u16 read at 0x{off:x}"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(buf: &[u8], off: usize) -> Result<u32, String> {
    let slice = buf
        .get(off..off + 4)
        .ok_or_else(|| format!("out-of-bounds u32 read at 0x{off:x}"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn format_guid_le(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() != 16 {
        return Err("GUID slice must be 16 bytes".to_string());
    }
    let d1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let d2 = u16::from_le_bytes([bytes[4], bytes[5]]);
    let d3 = u16::from_le_bytes([bytes[6], bytes[7]]);
    Ok(format!(
        "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    ))
}

/// Extracts the embedded `TYPELIB` resource from a PE executable read-only.
pub fn extract_pe_typelib_resource(pe: &[u8]) -> Result<&[u8], String> {
    if pe.len() < 0x40 || &pe[0..2] != b"MZ" {
        return Err("not a valid MZ PE executable".to_string());
    }
    let pe_off = read_u32(pe, 0x3C)? as usize;
    if pe.get(pe_off..pe_off + 4) != Some(b"PE\0\0") {
        return Err("invalid PE signature".to_string());
    }
    let num_sections = read_u16(pe, pe_off + 6)? as usize;
    let opt_hdr_size = read_u16(pe, pe_off + 20)? as usize;
    let opt_off = pe_off + 24;
    let magic = read_u16(pe, opt_off)?;
    let dd_off = match magic {
        0x10B => opt_off + 96,
        0x20B => opt_off + 112,
        other => return Err(format!("unsupported PE optional header magic: 0x{other:x}")),
    };

    let rsrc_rva = read_u32(pe, dd_off + 2 * 8)? as usize;
    let rsrc_size = read_u32(pe, dd_off + 2 * 8 + 4)? as usize;
    if rsrc_rva == 0 || rsrc_size == 0 {
        return Err("PE contains no .rsrc resource directory".to_string());
    }

    let sec_table_off = opt_off + opt_hdr_size;
    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let s = sec_table_off + i * 40;
        let virt_size = read_u32(pe, s + 8)? as usize;
        let virt_addr = read_u32(pe, s + 12)? as usize;
        let raw_size = read_u32(pe, s + 16)? as usize;
        let raw_ptr = read_u32(pe, s + 20)? as usize;
        sections.push((virt_addr, virt_size.max(raw_size), raw_ptr));
    }

    let rva_to_off = |rva: usize| -> Result<usize, String> {
        for &(va, sz, ptr) in &sections {
            if rva >= va && rva < va + sz {
                return Ok(ptr + (rva - va));
            }
        }
        Err(format!("unable to map RVA 0x{rva:x} to PE file offset"))
    };

    let rsrc_base = rva_to_off(rsrc_rva)?;
    let named_count = read_u16(pe, rsrc_base + 12)? as usize;

    let mut typelib_subdir_off = None;
    for i in 0..named_count {
        let entry_off = rsrc_base + 16 + i * 8;
        let name_field = read_u32(pe, entry_off)?;
        let data_field = read_u32(pe, entry_off + 4)?;
        if (name_field & 0x8000_0000) == 0 {
            continue;
        }
        let name_off = rsrc_base + (name_field & 0x7FFF_FFFF) as usize;
        let char_len = read_u16(pe, name_off)? as usize;
        let mut name = String::with_capacity(char_len);
        for c in 0..char_len {
            let cu = read_u16(pe, name_off + 2 + c * 2)?;
            name.push(char::from_u32(cu as u32).unwrap_or('?'));
        }
        if name == "TYPELIB" {
            if (data_field & 0x8000_0000) == 0 {
                return Err("expected TYPELIB resource entry to be a directory".to_string());
            }
            typelib_subdir_off = Some(rsrc_base + (data_field & 0x7FFF_FFFF) as usize);
            break;
        }
    }

    let lvl2 = typelib_subdir_off.ok_or_else(|| "TYPELIB resource not found in PE".to_string())?;
    let lvl2_entries = (read_u16(pe, lvl2 + 12)? + read_u16(pe, lvl2 + 14)?) as usize;
    if lvl2_entries == 0 {
        return Err("empty TYPELIB level-2 directory".to_string());
    }
    let lvl2_target = read_u32(pe, lvl2 + 16 + 4)?;
    if (lvl2_target & 0x8000_0000) == 0 {
        return Err("expected TYPELIB level-2 entry to point to language directory".to_string());
    }

    let lvl3 = rsrc_base + (lvl2_target & 0x7FFF_FFFF) as usize;
    let lvl3_entries = (read_u16(pe, lvl3 + 12)? + read_u16(pe, lvl3 + 14)?) as usize;
    if lvl3_entries == 0 {
        return Err("empty TYPELIB language directory".to_string());
    }
    let data_entry_rel = read_u32(pe, lvl3 + 16 + 4)?;
    if (data_entry_rel & 0x8000_0000) != 0 {
        return Err("unexpected nested directory at TYPELIB leaf".to_string());
    }

    let data_entry_off = rsrc_base + data_entry_rel as usize;
    let leaf_rva = read_u32(pe, data_entry_off)? as usize;
    let leaf_size = read_u32(pe, data_entry_off + 4)? as usize;
    let leaf_off = rva_to_off(leaf_rva)?;
    pe.get(leaf_off..leaf_off + leaf_size)
        .ok_or_else(|| "TYPELIB resource slice truncated".to_string())
}

/// Patches MSFT TypeLib parameter flags on `ISdoLoginServer` (`PARAMFLAG_NONE -> PARAMFLAG_FIN | PARAMFLAG_FOUT`).
pub fn patch_msft_typelib(original: &[u8]) -> Result<Vec<u8>, String> {
    if original.len() < 0x100 || &original[0..4] != b"MSFT" {
        return Err("unexpected TypeLib magic (expected MSFT)".to_string());
    }
    let mut data = original.to_vec();
    let count = read_u32(&data, 0x20)? as usize;
    let flags_hdr = read_u32(&data, 0x14)?;
    if (flags_hdr & 15) != 1 {
        return Err("expected Win32 MSFT TypeLib layout".to_string());
    }

    let directory = 0x54 + 4 * count + if (flags_hdr & 0x100) != 0 { 4 } else { 0 };
    let mut segments = Vec::with_capacity(15);
    for i in 0..15 {
        let seg_off = read_u32(&data, directory + i * 16)? as usize;
        let seg_len = read_u32(&data, directory + i * 16 + 4)? as usize;
        segments.push((seg_off, seg_len));
    }

    let guid_off = segments[5].0 + read_u32(&data, 8)? as usize;
    let tlb_guid = format_guid_le(
        data.get(guid_off..guid_off + 16)
            .ok_or_else(|| "TypeLib GUID out of range".to_string())?,
    )?;
    if tlb_guid != EXPECTED_TYPELIB_GUID {
        return Err(format!("unexpected TypeLib GUID: {tlb_guid}"));
    }

    let read_name = |buf: &[u8], offset: usize| -> Result<String, String> {
        let p = segments[7].0 + offset;
        let len = (read_u32(buf, p + 8)? & 0xFF) as usize;
        let bytes = buf
            .get(p + 12..p + 12 + len)
            .ok_or_else(|| "name entry out of bounds".to_string())?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|e| format!("invalid ASCII name in TypeLib: {e}"))
    };

    let mut changed = 0usize;
    for i in 0..count {
        let info = segments[0].0 + i * 100;
        let type_name = read_name(&data, read_u32(&data, info + 0x34)? as usize)?;
        if type_name != "ISdoLoginServer" {
            continue;
        }
        let iid_off = segments[5].0 + read_u32(&data, info + 0x2C)? as usize;
        let iid = format_guid_le(
            data.get(iid_off..iid_off + 16)
                .ok_or_else(|| "interface IID out of range".to_string())?,
        )?;
        if iid != EXPECTED_INTERFACE_IID {
            return Err(format!("unexpected ISdoLoginServer IID: {iid}"));
        }

        let mut cursor = read_u32(&data, info + 4)? as usize + 4;
        let func_count = (read_u32(&data, info + 24)? & 0xFFFF) as usize;
        for _ in 0..func_count {
            let size = read_u16(&data, cursor)? as usize;
            let argc = read_u16(&data, cursor + 20)? as usize;
            let slot = (read_u16(&data, cursor + 12)? / 4) as usize;
            for arg in 0..argc {
                let p = cursor + size - 12 * argc + 12 * arg;
                if ((slot == 7 || slot == 8) && arg == 2) || slot == 9 {
                    let param_name = read_name(&data, read_u32(&data, p + 4)? as usize)?;
                    let expected_ok = ((slot == 7 || slot == 8) && param_name == "bRet")
                        || (slot == 9 && (param_name == "token" || param_name == "sndaID"));
                    let cur_flag = read_u32(&data, p + 8)?;
                    if !expected_ok || (cur_flag != 0 && cur_flag != 3) {
                        return Err(format!(
                            "official interface changed at slot={slot} arg={arg} ({param_name}, flag={cur_flag})"
                        ));
                    }
                    data[p + 8..p + 12].copy_from_slice(&3u32.to_le_bytes());
                    changed += 1;
                }
            }
            cursor += size;
        }
    }

    if changed != 4 {
        return Err(format!("expected 4 updated parameters, got {changed}"));
    }
    let byte_diffs = original
        .iter()
        .zip(data.iter())
        .filter(|(a, b)| a != b)
        .count();
    if byte_diffs != 4 && byte_diffs != 0 {
        return Err(format!("unexpected byte diff count: {byte_diffs}"));
    }

    Ok(data)
}

/// Reads `SdoLoginComServer.exe` strictly read-only and writes `SdoLoginComServer.tlb` into `output_dir`.
pub fn generate_compat_typelib(exe_path: &Path, output_dir: &Path) -> Result<PathBuf, String> {
    let pe = fs::read(exe_path).map_err(|e| {
        format!(
            "failed to read {}: {e}",
            exe_path.display()
        )
    })?;
    let original = extract_pe_typelib_resource(&pe)?;
    let patched = patch_msft_typelib(original)?;

    fs::create_dir_all(output_dir)
        .map_err(|e| format!("failed to create {}: {e}", output_dir.display()))?;

    let orig_out = output_dir.join("SdoLoginComServer.original.tlb");
    let tlb_out = output_dir.join("SdoLoginComServer.tlb");

    if !orig_out.is_file() {
        fs::write(&orig_out, original)
            .map_err(|e| format!("failed to write {}: {e}", orig_out.display()))?;
    }
    if tlb_out.is_file() {
        let existing = fs::read(&tlb_out)
            .map_err(|e| format!("failed to inspect {}: {e}", tlb_out.display()))?;
        if existing == patched {
            return Ok(tlb_out);
        }
    }
    fs::write(&tlb_out, &patched)
        .map_err(|e| format!("failed to write {}: {e}", tlb_out.display()))?;
    Ok(tlb_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_and_patches_reference_com_server_if_present() {
        let ref_exe = Path::new(
            "/home/Astrian/.local/share/ff14-cn/pfx/drive_c/Program Files/上海数龙科技有限公司/最终幻想XIV/sdo/sdologin/SdoLoginComServer.exe",
        );
        if !ref_exe.is_file() {
            return;
        }
        let pe = fs::read(ref_exe).unwrap();
        let orig = extract_pe_typelib_resource(&pe).unwrap();
        assert_eq!(orig.len(), 2292);
        let patched = patch_msft_typelib(orig).unwrap();
        let diffs: Vec<usize> = orig
            .iter()
            .zip(patched.iter())
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i))
            .collect();
        assert_eq!(diffs, vec![2084, 2152, 2196, 2208]);
    }
}
