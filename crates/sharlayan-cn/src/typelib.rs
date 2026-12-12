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

    fn build_synthetic_msft_typelib() -> Vec<u8> {
        let mut tlb = vec![0u8; 0x380];
        tlb[0..4].copy_from_slice(b"MSFT");
        // GUID offset inside segment 5 = 0
        tlb[0x08..0x0C].copy_from_slice(&0u32.to_le_bytes());
        // Win32 layout flags (`(flags & 15) == 1`)
        tlb[0x14..0x18].copy_from_slice(&1u32.to_le_bytes());
        // 1 TypeInfo entry (`directory = 0x54 + 4 = 0x58`)
        tlb[0x20..0x24].copy_from_slice(&1u32.to_le_bytes());

        let write_seg = |buf: &mut [u8], idx: usize, off: u32, len: u32| {
            let base = 0x58 + idx * 16;
            buf[base..base + 4].copy_from_slice(&off.to_le_bytes());
            buf[base + 4..base + 8].copy_from_slice(&len.to_le_bytes());
        };
        // seg 0: TypeInfo @ 0x150 (100 bytes)
        write_seg(&mut tlb, 0, 0x150, 100);
        // seg 5: GUIDs @ 0x1C0 (32 bytes)
        write_seg(&mut tlb, 5, 0x1C0, 32);
        // seg 7: Names @ 0x1E0 (0x90 bytes)
        write_seg(&mut tlb, 7, 0x1E0, 0x90);

        // Segment 5 GUIDs:
        // +0: `d7438f4f-fea3-444c-967f-7c70f4a2d975`
        tlb[0x1C0..0x1D0].copy_from_slice(&[
            0x4f, 0x8f, 0x43, 0xd7, 0xa3, 0xfe, 0x4c, 0x44, 0x96, 0x7f, 0x7c, 0x70, 0xf4, 0xa2,
            0xd9, 0x75,
        ]);
        // +16: `624f0ae9-323d-497f-89fe-43e6b29fc06f`
        tlb[0x1D0..0x1E0].copy_from_slice(&[
            0xe9, 0x0a, 0x4f, 0x62, 0x3d, 0x32, 0x7f, 0x49, 0x89, 0xfe, 0x43, 0xe6, 0xb2, 0x9f,
            0xc0, 0x6f,
        ]);

        // Segment 7 Names (`p + 8` = len, `p + 12..` = ASCII):
        let write_name = |buf: &mut [u8], rel: usize, s: &[u8]| {
            let p = 0x1E0 + rel;
            buf[p + 8..p + 12].copy_from_slice(&(s.len() as u32).to_le_bytes());
            buf[p + 12..p + 12 + s.len()].copy_from_slice(s);
        };
        write_name(&mut tlb, 0x00, b"ISdoLoginServer");
        write_name(&mut tlb, 0x20, b"bRet");
        write_name(&mut tlb, 0x38, b"token");
        write_name(&mut tlb, 0x50, b"sndaID");
        write_name(&mut tlb, 0x68, b"inArg");

        // Segment 0 TypeInfo (`0x150`):
        tlb[0x150 + 4..0x150 + 8].copy_from_slice(&0x280u32.to_le_bytes()); // func stream @ 0x284
        tlb[0x150 + 24..0x150 + 28].copy_from_slice(&3u32.to_le_bytes()); // 3 methods
        tlb[0x150 + 0x2C..0x150 + 0x30].copy_from_slice(&16u32.to_le_bytes()); // IID @ seg5 + 16
        tlb[0x150 + 0x34..0x150 + 0x38].copy_from_slice(&0u32.to_le_bytes()); // name @ seg7 + 0

        // Function records @ `0x284`:
        let mut cur = 0x284usize;
        let mut push_func = |slot: u16, args: &[(u32, u32)]| {
            let argc = args.len();
            let rec_sz = 24 + 12 * argc;
            tlb[cur..cur + 2].copy_from_slice(&(rec_sz as u16).to_le_bytes());
            tlb[cur + 12..cur + 14].copy_from_slice(&(slot * 4).to_le_bytes());
            tlb[cur + 20..cur + 22].copy_from_slice(&(argc as u16).to_le_bytes());
            for (idx, &(name_off, flag)) in args.iter().enumerate() {
                let p = cur + 24 + 12 * idx;
                tlb[p + 4..p + 8].copy_from_slice(&name_off.to_le_bytes());
                tlb[p + 8..p + 12].copy_from_slice(&flag.to_le_bytes());
            }
            cur += rec_sz;
        };
        push_func(7, &[(0x68, 1), (0x68, 1), (0x20, 0)]); // slot 7 arg 2 `bRet`
        push_func(8, &[(0x68, 1), (0x68, 1), (0x20, 0)]); // slot 8 arg 2 `bRet`
        push_func(9, &[(0x38, 0), (0x50, 0)]); // slot 9 `token`, `sndaID`

        tlb
    }

    fn wrap_typelib_in_synthetic_pe32(tlb: &[u8]) -> Vec<u8> {
        let rsrc_rva = 0x1000u32;
        let rsrc_raw_ptr = 0x200usize;
        let leaf_rel = 0x90usize;
        let total_rsrc_sz = leaf_rel + tlb.len();
        let mut pe = vec![0u8; rsrc_raw_ptr + total_rsrc_sz];

        // DOS header + e_lfanew = 0x40
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());

        // NT headers (PE32 magic `0x10B`, 1 section `.rsrc`, opt header size = `0xE0`)
        let nt = 0x40usize;
        pe[nt..nt + 4].copy_from_slice(b"PE\0\0");
        pe[nt + 6..nt + 8].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections = 1
        pe[nt + 20..nt + 22].copy_from_slice(&0xE0u16.to_le_bytes()); // SizeOfOptionalHeader
        let opt = nt + 24;
        pe[opt..opt + 2].copy_from_slice(&0x10Bu16.to_le_bytes()); // PE32
        // DataDirectory[2] (RESOURCE) @ `opt + 96 + 16`
        let dd_rsrc = opt + 96 + 16;
        pe[dd_rsrc..dd_rsrc + 4].copy_from_slice(&rsrc_rva.to_le_bytes());
        pe[dd_rsrc + 4..dd_rsrc + 8].copy_from_slice(&(total_rsrc_sz as u32).to_le_bytes());

        // Section table[0] @ `opt + 0xE0 = 0x138`
        let sec = opt + 0xE0;
        pe[sec..sec + 5].copy_from_slice(b".rsrc");
        pe[sec + 8..sec + 12].copy_from_slice(&(total_rsrc_sz as u32).to_le_bytes());
        pe[sec + 12..sec + 16].copy_from_slice(&rsrc_rva.to_le_bytes());
        pe[sec + 16..sec + 20].copy_from_slice(&(total_rsrc_sz as u32).to_le_bytes());
        pe[sec + 20..sec + 24].copy_from_slice(&(rsrc_raw_ptr as u32).to_le_bytes());

        // `.rsrc` tree @ `0x200`:
        // Level 1 (`+0x00`): 1 named entry -> name @ `+0x60` ("TYPELIB"), subdir @ `+0x20`
        let b = rsrc_raw_ptr;
        pe[b + 12..b + 14].copy_from_slice(&1u16.to_le_bytes());
        pe[b + 16..b + 20].copy_from_slice(&(0x8000_0060u32).to_le_bytes());
        pe[b + 20..b + 24].copy_from_slice(&(0x8000_0020u32).to_le_bytes());

        // Level 2 (`+0x20`): 1 ID entry -> subdir @ `+0x40`
        pe[b + 0x20 + 14..b + 0x20 + 16].copy_from_slice(&1u16.to_le_bytes());
        pe[b + 0x20 + 20..b + 0x20 + 24].copy_from_slice(&(0x8000_0040u32).to_le_bytes());

        // Level 3 (`+0x40`): 1 language entry -> data entry @ `+0x78`
        pe[b + 0x40 + 14..b + 0x40 + 16].copy_from_slice(&1u16.to_le_bytes());
        pe[b + 0x40 + 20..b + 0x40 + 24].copy_from_slice(&(0x78u32).to_le_bytes());

        // UTF-16 resource name `"TYPELIB"` @ `+0x60`
        let name_utf16: Vec<u16> = "TYPELIB".encode_utf16().collect();
        pe[b + 0x60..b + 0x62].copy_from_slice(&(name_utf16.len() as u16).to_le_bytes());
        for (i, cu) in name_utf16.iter().enumerate() {
            let off = b + 0x62 + i * 2;
            pe[off..off + 2].copy_from_slice(&cu.to_le_bytes());
        }

        // IMAGE_RESOURCE_DATA_ENTRY @ `+0x78`
        let leaf_rva = rsrc_rva + leaf_rel as u32;
        pe[b + 0x78..b + 0x7C].copy_from_slice(&leaf_rva.to_le_bytes());
        pe[b + 0x7C..b + 0x80].copy_from_slice(&(tlb.len() as u32).to_le_bytes());

        // Payload @ `+0x90`
        pe[b + leaf_rel..b + leaf_rel + tlb.len()].copy_from_slice(tlb);
        pe
    }

    #[test]
    fn synthetic_pe_extracts_and_patches_msft_typelib_and_idempotently_writes_tlb() {
        let orig_tlb = build_synthetic_msft_typelib();
        let pe = wrap_typelib_in_synthetic_pe32(&orig_tlb);

        let extracted = extract_pe_typelib_resource(&pe).unwrap();
        assert_eq!(extracted, orig_tlb.as_slice());

        let patched = patch_msft_typelib(extracted).unwrap();
        let diffs: Vec<(usize, u8, u8)> = extracted
            .iter()
            .zip(patched.iter())
            .enumerate()
            .filter_map(|(i, (&a, &b))| (a != b).then_some((i, a, b)))
            .collect();
        assert_eq!(
            diffs.len(),
            4,
            "must patch exact 4 parameter flag bytes from 0 -> 3"
        );
        assert!(diffs.iter().all(|&(_, old_b, new_b)| old_b == 0 && new_b == 3));

        // Idempotent second pass on already-patched TypeLib must also succeed cleanly
        let patched_twice = patch_msft_typelib(&patched).unwrap();
        assert_eq!(patched_twice, patched);

        // End-to-end `generate_compat_typelib` disk test
        let tmp_dir = std::env::temp_dir().join(format!(
            "sharlayan-typelib-synth-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();
        let exe_path = tmp_dir.join("SdoLoginComServer.exe");
        let out_dir = tmp_dir.join("FF14Compat");
        fs::write(&exe_path, &pe).unwrap();

        let tlb_path = generate_compat_typelib(&exe_path, &out_dir).unwrap();
        assert_eq!(fs::read(&tlb_path).unwrap(), patched);
        assert_eq!(
            fs::read(out_dir.join("SdoLoginComServer.original.tlb")).unwrap(),
            orig_tlb
        );
        // Second invocation hits idempotent byte-comparison fast path
        assert_eq!(generate_compat_typelib(&exe_path, &out_dir).unwrap(), tlb_path);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    #[ignore = "manual test: requires official SdoLoginComServer.exe via SHARLAYAN_TEST_SDO_COM_EXE"]
    fn extracts_and_patches_real_sdo_com_server_manual() {
        let ref_exe = std::env::var_os("SHARLAYAN_TEST_SDO_COM_EXE")
            .map(PathBuf::from)
            .expect("set SHARLAYAN_TEST_SDO_COM_EXE to a local official SdoLoginComServer.exe");
        assert!(
            ref_exe.is_file(),
            "SHARLAYAN_TEST_SDO_COM_EXE does not point to an existing file: {}",
            ref_exe.display()
        );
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
