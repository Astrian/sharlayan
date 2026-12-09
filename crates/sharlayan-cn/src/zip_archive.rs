//! Streaming Central-Directory ZIP archive reader tailored for Shengqu V3 patch `.zip` packages.
//!
//! Handles:
//! - Standard ZIP & ZIP64 End-of-Central-Directory (`PK\x05\x06` / `PK\x06\x06`)
//! - Backslash/forward-slash path normalization (`Pkg\game\...` <-> `Pkg/game/...`)
//! - Stored (`method = 0`) and Deflate (`method = 8`) streaming readers with on-the-fly CRC-32 verification

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use crc32fast::Hasher as Crc32Hasher;
use flate2::read::DeflateDecoder;

#[derive(Debug, Clone)]
pub struct ZipEntryMeta {
    pub raw_name: String,
    pub method: u16,
    pub crc32: u32,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub local_header_offset: u64,
}

pub struct PatchZipArchive {
    file_path: std::path::PathBuf,
    file_len: u64,
    entries_by_norm_name: HashMap<String, ZipEntryMeta>,
}

/// Maximum uncompressed byte size permitted for in-memory manifest reads (`read_entry_to_vec`),
/// preventing crafted ZIP headers or decompression bombs from exhausting handheld RAM.
pub const MAX_IN_MEMORY_ZIP_ENTRY_BYTES: u64 = 32 * 1024 * 1024;

impl PatchZipArchive {
    pub fn open(path: &Path) -> Result<Self, String> {
        let mut f =
            File::open(path).map_err(|e| format!("failed opening patch zip {}: {e}", path.display()))?;
        let file_len = f
            .metadata()
            .map_err(|e| format!("failed stating patch zip {}: {e}", path.display()))?
            .len();
        if file_len < 22 {
            return Err(format!("invalid or truncated ZIP archive: {}", path.display()));
        }

        // 65535 max comment + 22 EOCD + 20 ZIP64 EOCD Locator = 65577 bytes
        let tail_len = file_len.min(65_577) as usize;
        let tail_start = file_len - tail_len as u64;
        f.seek(SeekFrom::Start(tail_start))
            .map_err(|e| format!("seek error reading ZIP EOCD: {e}"))?;
        let mut tail = vec![0u8; tail_len];
        f.read_exact(&mut tail)
            .map_err(|e| format!("read error reading ZIP EOCD: {e}"))?;

        let eocd_rel = find_eocd(&tail)
            .ok_or_else(|| format!("ZIP End-of-Central-Directory signature not found in {}", path.display()))?;

        let mut cd_size = u32::from_le_bytes(tail[eocd_rel + 12..eocd_rel + 16].try_into().unwrap()) as u64;
        let mut cd_offset = u32::from_le_bytes(tail[eocd_rel + 16..eocd_rel + 20].try_into().unwrap()) as u64;

        // Check ZIP64 EOCD Locator (`PK\x06\x07`, 20 bytes immediately preceding EOCD)
        if eocd_rel >= 20 && &tail[eocd_rel - 20..eocd_rel - 16] == b"PK\x06\x07" {
            let z64_eocd_off =
                u64::from_le_bytes(tail[eocd_rel - 12..eocd_rel - 4].try_into().unwrap());
            if z64_eocd_off
                .checked_add(56)
                .is_none_or(|end| end > file_len)
            {
                return Err("ZIP64 EOCD offset out of archive bounds".to_string());
            }
            let mut z64_hdr = [0u8; 56];
            f.seek(SeekFrom::Start(z64_eocd_off))
                .map_err(|e| format!("failed seeking ZIP64 EOCD: {e}"))?;
            f.read_exact(&mut z64_hdr)
                .map_err(|e| format!("failed reading ZIP64 EOCD: {e}"))?;
            if &z64_hdr[0..4] != b"PK\x06\x06" {
                return Err("invalid ZIP64 EOCD header signature".to_string());
            }
            cd_size = u64::from_le_bytes(z64_hdr[40..48].try_into().unwrap());
            cd_offset = u64::from_le_bytes(z64_hdr[48..56].try_into().unwrap());
        } else if cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
            return Err("ZIP64 Central Directory sentinel present without ZIP64 EOCD locator".to_string());
        }

        if cd_size > 128 * 1024 * 1024
            || cd_offset
                .checked_add(cd_size)
                .is_none_or(|end| end > file_len)
        {
            return Err("ZIP Central Directory bounds invalid".to_string());
        }

        f.seek(SeekFrom::Start(cd_offset))
            .map_err(|e| format!("failed seeking ZIP Central Directory: {e}"))?;
        let mut cd_buf = vec![0u8; cd_size as usize];
        f.read_exact(&mut cd_buf)
            .map_err(|e| format!("failed reading ZIP Central Directory: {e}"))?;

        let mut entries_by_norm_name = HashMap::new();
        let mut p = 0usize;
        while p < cd_buf.len() {
            if p + 46 > cd_buf.len() || &cd_buf[p..p + 4] != b"PK\x01\x02" {
                return Err("corrupted entry header in ZIP Central Directory".to_string());
            }
            let gp_flags = u16::from_le_bytes(cd_buf[p + 8..p + 10].try_into().unwrap());
            if (gp_flags & 0x0001) != 0 {
                return Err("encrypted ZIP entries are not supported".to_string());
            }
            let method = u16::from_le_bytes(cd_buf[p + 10..p + 12].try_into().unwrap());
            let crc32 = u32::from_le_bytes(cd_buf[p + 16..p + 20].try_into().unwrap());
            let mut csize = u32::from_le_bytes(cd_buf[p + 20..p + 24].try_into().unwrap()) as u64;
            let mut usize_val = u32::from_le_bytes(cd_buf[p + 24..p + 28].try_into().unwrap()) as u64;
            let nlen = u16::from_le_bytes(cd_buf[p + 28..p + 30].try_into().unwrap()) as usize;
            let elen = u16::from_le_bytes(cd_buf[p + 30..p + 32].try_into().unwrap()) as usize;
            let clen = u16::from_le_bytes(cd_buf[p + 32..p + 34].try_into().unwrap()) as usize;
            let mut loc_off = u32::from_le_bytes(cd_buf[p + 42..p + 46].try_into().unwrap()) as u64;

            let name_start = p
                .checked_add(46)
                .ok_or_else(|| "ZIP Central Directory offset overflow".to_string())?;
            let extra_start = name_start
                .checked_add(nlen)
                .ok_or_else(|| "ZIP Central Directory filename length overflow".to_string())?;
            let comment_start = extra_start
                .checked_add(elen)
                .ok_or_else(|| "ZIP Central Directory extra length overflow".to_string())?;
            let meta_end = comment_start
                .checked_add(clen)
                .ok_or_else(|| "ZIP Central Directory comment length overflow".to_string())?;
            if meta_end > cd_buf.len() {
                return Err("truncated entry in ZIP Central Directory".to_string());
            }
            let raw_name =
                String::from_utf8_lossy(&cd_buf[name_start..extra_start]).into_owned();
            let extra = &cd_buf[extra_start..comment_start];

            if usize_val == 0xFFFF_FFFF || csize == 0xFFFF_FFFF || loc_off == 0xFFFF_FFFF {
                parse_zip64_extra(extra, &mut usize_val, &mut csize, &mut loc_off)?;
            }
            if loc_off
                .checked_add(30)
                .and_then(|v| v.checked_add(csize))
                .is_none_or(|end| end > file_len)
            {
                return Err(format!("ZIP entry `{raw_name}` payload exceeds archive bounds"));
            }

            let norm = normalize_zip_key(&raw_name);
            entries_by_norm_name.insert(
                norm,
                ZipEntryMeta {
                    raw_name,
                    method,
                    crc32,
                    compressed_size: csize,
                    uncompressed_size: usize_val,
                    local_header_offset: loc_off,
                },
            );
            p = meta_end;
        }

        Ok(Self {
            file_path: path.to_path_buf(),
            file_len,
            entries_by_norm_name,
        })
    }

    pub fn contains(&self, name: &str) -> bool {
        self.entries_by_norm_name
            .contains_key(&normalize_zip_key(name))
    }

    pub fn read_entry_to_vec(&self, name: &str) -> Result<Vec<u8>, String> {
        if let Some(uncomp) = self.entry_uncompressed_size(name) {
            if uncomp > MAX_IN_MEMORY_ZIP_ENTRY_BYTES {
                return Err(format!(
                    "ZIP entry `{name}` uncompressed size ({uncomp} bytes) exceeds 32 MiB in-memory cap"
                ));
            }
        }
        let reader = self.open_entry_stream(name)?;
        let mut out = Vec::new();
        reader
            .take(MAX_IN_MEMORY_ZIP_ENTRY_BYTES + 1)
            .read_to_end(&mut out)
            .map_err(|e| format!("failed reading ZIP entry `{name}`: {e}"))?;
        if out.len() as u64 > MAX_IN_MEMORY_ZIP_ENTRY_BYTES {
            return Err(format!(
                "ZIP entry `{name}` exceeded 32 MiB in-memory decompression limit"
            ));
        }
        Ok(out)
    }

    /// Returns the uncompressed byte size recorded in the Central Directory for `name`, if present.
    pub fn entry_uncompressed_size(&self, name: &str) -> Option<u64> {
        let norm = normalize_zip_key(name);
        self.entries_by_norm_name.get(&norm).map(|m| m.uncompressed_size)
    }

    /// Opens a streaming reader for `name` that verifies uncompressed length & CRC-32 in flight and at EOF.
    pub fn open_entry_stream(&self, name: &str) -> Result<Box<dyn Read>, String> {
        let norm = normalize_zip_key(name);
        let meta = self
            .entries_by_norm_name
            .get(&norm)
            .ok_or_else(|| format!("entry `{name}` not found in patch archive"))?
            .clone();

        let mut f = File::open(&self.file_path)
            .map_err(|e| format!("failed opening {} for entry `{name}`: {e}", self.file_path.display()))?;
        f.seek(SeekFrom::Start(meta.local_header_offset))
            .map_err(|e| format!("failed seeking local header for `{name}`: {e}"))?;

        let mut lhdr = [0u8; 30];
        f.read_exact(&mut lhdr)
            .map_err(|e| format!("failed reading local header for `{name}`: {e}"))?;
        if &lhdr[0..4] != b"PK\x03\x04" {
            return Err(format!("invalid ZIP local header magic for `{name}`"));
        }
        let lhdr_flags = u16::from_le_bytes(lhdr[6..8].try_into().unwrap());
        if (lhdr_flags & 0x0001) != 0 {
            return Err(format!("encrypted ZIP local header on `{name}`"));
        }
        let nlen = u16::from_le_bytes(lhdr[26..28].try_into().unwrap()) as u64;
        let elen = u16::from_le_bytes(lhdr[28..30].try_into().unwrap()) as u64;
        let data_start = meta
            .local_header_offset
            .checked_add(30)
            .and_then(|v| v.checked_add(nlen))
            .and_then(|v| v.checked_add(elen))
            .ok_or_else(|| format!("ZIP local header offset overflow for `{name}`"))?;
        if data_start
            .checked_add(meta.compressed_size)
            .is_none_or(|end| end > self.file_len)
        {
            return Err(format!("ZIP compressed payload out of bounds for `{name}`"));
        }
        f.seek(SeekFrom::Start(data_start))
            .map_err(|e| format!("failed seeking compressed payload for `{name}`: {e}"))?;

        let bounded = io::BufReader::with_capacity(256 * 1024, f.take(meta.compressed_size));
        let inner: Box<dyn Read> = match meta.method {
            0 => Box::new(bounded),
            8 => Box::new(DeflateDecoder::new(bounded)),
            other => {
                return Err(format!(
                    "unsupported ZIP compression method {other} on `{}`",
                    meta.raw_name
                ))
            }
        };

        Ok(Box::new(Crc32CheckedReader {
            inner,
            hasher: Crc32Hasher::new(),
            bytes_read: 0,
            expected_size: meta.uncompressed_size,
            expected_crc32: meta.crc32,
            entry_name: meta.raw_name,
            verified: false,
        }))
    }
}

struct Crc32CheckedReader {
    inner: Box<dyn Read>,
    hasher: Crc32Hasher,
    bytes_read: u64,
    expected_size: u64,
    expected_crc32: u32,
    entry_name: String,
    verified: bool,
}

impl Read for Crc32CheckedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.bytes_read = self.bytes_read.saturating_add(n as u64);
            if self.bytes_read > self.expected_size {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "ZIP entry {} exceeded declared uncompressed size ({} > {})",
                        self.entry_name, self.bytes_read, self.expected_size
                    ),
                ));
            }
            self.hasher.update(&buf[..n]);
        } else if !self.verified {
            self.verified = true;
            if self.bytes_read != self.expected_size {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "ZIP size mismatch on {}: expected {}, got {}",
                        self.entry_name, self.expected_size, self.bytes_read
                    ),
                ));
            }
            let actual_crc = self.hasher.clone().finalize();
            if actual_crc != self.expected_crc32 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "ZIP CRC32 mismatch on {}: expected 0x{:08x}, got 0x{actual_crc:08x}",
                        self.entry_name, self.expected_crc32
                    ),
                ));
            }
        }
        Ok(n)
    }
}

fn normalize_zip_key(name: &str) -> String {
    name.trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}

fn find_eocd(tail: &[u8]) -> Option<usize> {
    if tail.len() < 22 {
        return None;
    }
    // Pass 1: exact EOF alignment (canonical ZIP without trailing padding bytes).
    for i in (0..=tail.len() - 22).rev() {
        if &tail[i..i + 4] == b"PK\x05\x06" {
            let comment_len = u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as usize;
            if i + 22 + comment_len == tail.len() {
                return Some(i);
            }
        }
    }
    // Pass 2: tolerate trailing zero/signature padding bytes appended after the EOCD comment.
    for i in (0..=tail.len() - 22).rev() {
        if &tail[i..i + 4] == b"PK\x05\x06" {
            let comment_len = u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as usize;
            if i + 22 + comment_len <= tail.len() {
                return Some(i);
            }
        }
    }
    None
}

fn parse_zip64_extra(
    extra: &[u8],
    usize_val: &mut u64,
    csize: &mut u64,
    loc_off: &mut u64,
) -> Result<(), String> {
    let need_usize = *usize_val == 0xFFFF_FFFF;
    let need_csize = *csize == 0xFFFF_FFFF;
    let need_loc = *loc_off == 0xFFFF_FFFF;

    let mut p = 0usize;
    while p + 4 <= extra.len() {
        let header_id = u16::from_le_bytes([extra[p], extra[p + 1]]);
        let data_sz = u16::from_le_bytes([extra[p + 2], extra[p + 3]]) as usize;
        if p + 4 + data_sz > extra.len() {
            return Err("truncated extra field in ZIP Central Directory".to_string());
        }
        if header_id == 0x0001 {
            let mut q = p + 4;
            let end = p + 4 + data_sz;
            if need_usize {
                if q + 8 > end {
                    return Err("ZIP64 extra field missing uncompressed size".to_string());
                }
                *usize_val = u64::from_le_bytes(extra[q..q + 8].try_into().unwrap());
                q += 8;
            }
            if need_csize {
                if q + 8 > end {
                    return Err("ZIP64 extra field missing compressed size".to_string());
                }
                *csize = u64::from_le_bytes(extra[q..q + 8].try_into().unwrap());
                q += 8;
            }
            if need_loc {
                if q + 8 > end {
                    return Err("ZIP64 extra field missing local header offset".to_string());
                }
                *loc_off = u64::from_le_bytes(extra[q..q + 8].try_into().unwrap());
            }
            return Ok(());
        }
        p += 4 + data_sz;
    }
    Err("missing ZIP64 extra field (0x0001) for 0xFFFFFFFF Central Directory sentinel".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::DeflateEncoder;
    use flate2::Compression;
    use std::fs;
    use std::io::Write;

    fn build_single_entry_zip(name: &str, payload: &[u8], fake_declared_uncomp: Option<u32>) -> Vec<u8> {
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(payload).unwrap();
        let comp = enc.finish().unwrap();

        let mut crc_h = Crc32Hasher::new();
        crc_h.update(payload);
        let crc = crc_h.finalize();
        let declared_uncomp = fake_declared_uncomp.unwrap_or(payload.len() as u32);

        let nb = name.as_bytes();
        let mut out = Vec::new();
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        out.extend_from_slice(&declared_uncomp.to_le_bytes());
        out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(nb);
        out.extend_from_slice(&comp);

        let cd_off = out.len() as u32;
        let mut cd = Vec::new();
        cd.extend_from_slice(b"PK\x01\x02");
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&8u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        cd.extend_from_slice(&declared_uncomp.to_le_bytes());
        cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(nb);

        out.extend_from_slice(&cd);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn opens_zip_with_trailing_bytes_and_stops_streaming_zip_bomb_in_flight() {
        let dir = std::env::temp_dir().join(format!("sharlayan-zip-unit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 1. Trailing padding bytes after EOCD + empty-slice `read(&mut [])` safety
        let payload = b"Sharlayan V3 Patch Payload";
        let mut padded_zip = build_single_entry_zip("Pkg\\game\\test.dat", payload, None);
        padded_zip.extend_from_slice(&[0u8; 32]);
        let padded_path = dir.join("padded.zip");
        fs::write(&padded_path, &padded_zip).unwrap();

        let arch = PatchZipArchive::open(&padded_path).unwrap();
        let mut stream = arch.open_entry_stream("Pkg/game/test.dat").unwrap();
        assert_eq!(stream.read(&mut []).unwrap(), 0);
        let mut read_back = Vec::new();
        stream.read_to_end(&mut read_back).unwrap();
        assert_eq!(read_back, payload);

        // 2. Streaming Deflate bomb: declares 64 bytes uncompressed, actually expands to 256 KiB
        let bomb_raw = vec![0x41u8; 256 * 1024];
        let bomb_zip = build_single_entry_zip("Pkg\\game\\bomb.dat", &bomb_raw, Some(64));
        let bomb_path = dir.join("bomb.zip");
        fs::write(&bomb_path, &bomb_zip).unwrap();

        let bomb_arch = PatchZipArchive::open(&bomb_path).unwrap();
        let mut bomb_stream = bomb_arch.open_entry_stream("Pkg/game/bomb.dat").unwrap();
        let mut sink = Vec::new();
        let mut chunk = [0u8; 256];
        let mut err_hit = false;
        loop {
            match bomb_stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => sink.extend_from_slice(&chunk[..n]),
                Err(e) => {
                    assert!(e.to_string().contains("exceeded declared uncompressed size"));
                    err_hit = true;
                    break;
                }
            }
        }
        assert!(err_hit, "streaming reader must abort immediately on size overrun");
        assert!(
            sink.len() <= 256,
            "streaming bomb must be aborted on the very first overflowing chunk, wrote {}",
            sink.len()
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
