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

        let tail_len = file_len.min(65_557) as usize;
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
            let mut z64_hdr = [0u8; 56];
            f.seek(SeekFrom::Start(z64_eocd_off))
                .map_err(|e| format!("failed seeking ZIP64 EOCD: {e}"))?;
            f.read_exact(&mut z64_hdr)
                .map_err(|e| format!("failed reading ZIP64 EOCD: {e}"))?;
            if &z64_hdr[0..4] == b"PK\x06\x06" {
                cd_size = u64::from_le_bytes(z64_hdr[40..48].try_into().unwrap());
                cd_offset = u64::from_le_bytes(z64_hdr[48..56].try_into().unwrap());
            }
        }

        if cd_size > 128 * 1024 * 1024 || cd_offset.saturating_add(cd_size) > file_len {
            return Err("ZIP Central Directory bounds invalid".to_string());
        }

        f.seek(SeekFrom::Start(cd_offset))
            .map_err(|e| format!("failed seeking ZIP Central Directory: {e}"))?;
        let mut cd_buf = vec![0u8; cd_size as usize];
        f.read_exact(&mut cd_buf)
            .map_err(|e| format!("failed reading ZIP Central Directory: {e}"))?;

        let mut entries_by_norm_name = HashMap::new();
        let mut p = 0usize;
        while p + 46 <= cd_buf.len() && &cd_buf[p..p + 4] == b"PK\x01\x02" {
            let method = u16::from_le_bytes(cd_buf[p + 10..p + 12].try_into().unwrap());
            let crc32 = u32::from_le_bytes(cd_buf[p + 16..p + 20].try_into().unwrap());
            let mut csize = u32::from_le_bytes(cd_buf[p + 20..p + 24].try_into().unwrap()) as u64;
            let mut usize_val = u32::from_le_bytes(cd_buf[p + 24..p + 28].try_into().unwrap()) as u64;
            let nlen = u16::from_le_bytes(cd_buf[p + 28..p + 30].try_into().unwrap()) as usize;
            let elen = u16::from_le_bytes(cd_buf[p + 30..p + 32].try_into().unwrap()) as usize;
            let clen = u16::from_le_bytes(cd_buf[p + 32..p + 34].try_into().unwrap()) as usize;
            let mut loc_off = u32::from_le_bytes(cd_buf[p + 42..p + 46].try_into().unwrap()) as u64;

            let meta_end = p + 46 + nlen + elen + clen;
            if meta_end > cd_buf.len() {
                return Err("truncated entry in ZIP Central Directory".to_string());
            }
            let raw_name =
                String::from_utf8_lossy(&cd_buf[p + 46..p + 46 + nlen]).into_owned();
            let extra = &cd_buf[p + 46 + nlen..p + 46 + nlen + elen];

            if usize_val == 0xFFFF_FFFF || csize == 0xFFFF_FFFF || loc_off == 0xFFFF_FFFF {
                parse_zip64_extra(extra, &mut usize_val, &mut csize, &mut loc_off);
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

    /// Opens a streaming reader for `name` that verifies uncompressed length & CRC-32 at EOF.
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
        let nlen = u16::from_le_bytes(lhdr[26..28].try_into().unwrap()) as u64;
        let elen = u16::from_le_bytes(lhdr[28..30].try_into().unwrap()) as u64;
        let data_start = meta.local_header_offset + 30 + nlen + elen;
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
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.hasher.update(&buf[..n]);
            self.bytes_read += n as u64;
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
    for i in (0..=tail.len() - 22).rev() {
        if &tail[i..i + 4] == b"PK\x05\x06" {
            let comment_len = u16::from_le_bytes([tail[i + 20], tail[i + 21]]) as usize;
            if i + 22 + comment_len == tail.len() {
                return Some(i);
            }
        }
    }
    None
}

fn parse_zip64_extra(extra: &[u8], usize_val: &mut u64, csize: &mut u64, loc_off: &mut u64) {
    let mut p = 0usize;
    while p + 4 <= extra.len() {
        let header_id = u16::from_le_bytes([extra[p], extra[p + 1]]);
        let data_sz = u16::from_le_bytes([extra[p + 2], extra[p + 3]]) as usize;
        if p + 4 + data_sz > extra.len() {
            break;
        }
        if header_id == 0x0001 {
            let mut q = p + 4;
            let end = p + 4 + data_sz;
            if *usize_val == 0xFFFF_FFFF && q + 8 <= end {
                *usize_val = u64::from_le_bytes(extra[q..q + 8].try_into().unwrap());
                q += 8;
            }
            if *csize == 0xFFFF_FFFF && q + 8 <= end {
                *csize = u64::from_le_bytes(extra[q..q + 8].try_into().unwrap());
                q += 8;
            }
            if *loc_off == 0xFFFF_FFFF && q + 8 <= end {
                *loc_off = u64::from_le_bytes(extra[q..q + 8].try_into().unwrap());
            }
            break;
        }
        p += 4 + data_sz;
    }
}
