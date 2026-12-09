//! Zero-reread streaming "1-Read-3-Compute" (一读三算) RFC 3284 VCDIFF (`xdelta3`) patch pipeline.
//!
//! Architecture:
//! ```text
//! Old .dat (POSIX_FADV_SEQUENTIAL, single pass 0..EOF)
//!     ├──► [1] OldMd5Hasher (verifies OriginMD5)
//!     └──► [2] Sliding Source Buffer ──► VCDIFF / xdelta3 Decoder (verifies XD3_ADLER32)
//!                                              ├──► [3] NewMd5Hasher (verifies ResultMD5)
//!                                              └──► BufWriter(.sharlayan.tmp) ──► fsync ──► atomic rename
//! ```

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::md5::{advise_sequential_file, Md5Hasher};

static PATCH_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

const VCDIFF_MAGIC: [u8; 4] = [0xD6, 0xC3, 0xC4, 0x00];

const VCD_DECOMPRESS: u8 = 0x01;
const VCD_CODETABLE: u8 = 0x02;
const VCD_APPHEADER: u8 = 0x04;

const WIN_VCD_SOURCE: u8 = 0x01;
const WIN_VCD_TARGET: u8 = 0x02;
const WIN_VCD_ADLER32: u8 = 0x04;

/// Retain up to 16 MiB of recently streamed source bytes so adjacent overlapping `xdelta3`
/// source windows never trigger backward seeks on MicroSD or NVMe media.
const SLIDING_RETENTION_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchApplyStats {
    pub origin_md5_upper: String,
    pub result_md5_upper: String,
    pub target_bytes_written: u64,
    pub windows_decoded: usize,
    /// Number of fallback random reads required (`0` when strictly sequential/sliding!).
    pub fallback_seeks: usize,
}

/// Applies an `xdelta3` / RFC 3284 delta stream (`delta_reader`) onto `old_file_path`,
/// verifying `expected_origin_md5` and `expected_result_md5` BEFORE atomically replacing `target_file_path`.
pub fn apply_xdelta3_file_1read3compute<D: Read>(
    old_file_path: &Path,
    delta_reader: D,
    target_file_path: &Path,
    expected_origin_md5: Option<&str>,
    expected_result_md5: Option<&str>,
    stream_buffer_bytes: usize,
) -> Result<PatchApplyStats, String> {
    apply_xdelta3_file_1read3compute_with_hook(
        old_file_path,
        delta_reader,
        target_file_path,
        expected_origin_md5,
        expected_result_md5,
        stream_buffer_bytes,
        |_| {},
    )
}

/// Applies an `xdelta3` / RFC 3284 delta stream (`delta_reader`) onto `old_file_path` while
/// reporting monotonically advancing origin bytes (`on_origin_cursor`) for live UI merge progress.
pub fn apply_xdelta3_file_1read3compute_with_hook<D: Read, F: FnMut(u64)>(
    old_file_path: &Path,
    delta_reader: D,
    target_file_path: &Path,
    expected_origin_md5: Option<&str>,
    expected_result_md5: Option<&str>,
    stream_buffer_bytes: usize,
    on_origin_cursor: F,
) -> Result<PatchApplyStats, String> {
    apply_xdelta3_file_1read3compute_with_retention(
        old_file_path,
        delta_reader,
        target_file_path,
        expected_origin_md5,
        expected_result_md5,
        stream_buffer_bytes,
        SLIDING_RETENTION_BYTES,
        on_origin_cursor,
    )
}

/// Internal/QA entry point allowing a custom sliding retention window (`retention_bytes`) so
/// multi-window eviction, `VecDeque` wrap-around, and disk fallback-seeks can be stress-tested
/// deterministically on megabyte-scale fixtures without multi-gigabyte disk I/O.
#[allow(clippy::too_many_arguments)]
pub fn apply_xdelta3_file_1read3compute_with_retention<D: Read, F: FnMut(u64)>(
    old_file_path: &Path,
    delta_reader: D,
    target_file_path: &Path,
    expected_origin_md5: Option<&str>,
    expected_result_md5: Option<&str>,
    stream_buffer_bytes: usize,
    retention_bytes: usize,
    mut on_origin_cursor: F,
) -> Result<PatchApplyStats, String> {
    let buf_cap = stream_buffer_bytes.max(64 * 1024);
    let retention_cap = retention_bytes.max(16 * 1024);
    let old_file = File::open(old_file_path).map_err(|e| {
        format!(
            "failed to open origin file {}: {e}",
            old_file_path.display()
        )
    })?;
    advise_sequential_file(&old_file);

    if let Some(parent) = target_file_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!("failed creating target directory {}: {e}", parent.display())
            })?;
        }
    }

    let existing_perms = fs::metadata(target_file_path).ok().map(|m| m.permissions());
    let (tmp_file, tmp_path) = create_exclusive_patch_temp_file(target_file_path)?;

    let outcome = (|| -> Result<PatchApplyStats, String> {
        let mut source = SequentialHashingSource::new(
            old_file,
            old_file_path,
            buf_cap,
            retention_cap,
            &mut on_origin_cursor,
        );
        let mut out_writer = HashingTargetWriter::new(BufWriter::with_capacity(buf_cap, tmp_file));

        let windows_decoded =
            decode_vcdiff_stream(&mut source, delta_reader, &mut out_writer, retention_cap)?;
        source.drain_remaining_for_hash()?;
        let (origin_md5_upper, fallback_seeks) = source.finalize();

        if let Some(exp_orig) = expected_origin_md5.map(str::trim).filter(|s| !s.is_empty()) {
            if !origin_md5_upper.eq_ignore_ascii_case(exp_orig) {
                return Err(format!(
                    "Origin MD5 mismatch on {}: expected {}, got {}",
                    old_file_path.display(),
                    exp_orig.to_ascii_uppercase(),
                    origin_md5_upper
                ));
            }
        }

        let (buf_writer, result_md5_upper, target_bytes_written) = out_writer.finalize()?;
        if let Some(exp_res) = expected_result_md5.map(str::trim).filter(|s| !s.is_empty()) {
            if !result_md5_upper.eq_ignore_ascii_case(exp_res) {
                return Err(format!(
                    "Result MD5 mismatch on {}: expected {}, got {}",
                    target_file_path.display(),
                    exp_res.to_ascii_uppercase(),
                    result_md5_upper
                ));
            }
        }

        let inner_file = buf_writer
            .into_inner()
            .map_err(|e| format!("failed flushing staged target {}: {e}", tmp_path.display()))?;
        if let Some(perms) = existing_perms {
            let _ = inner_file.set_permissions(perms);
        }
        inner_file
            .sync_all()
            .map_err(|e| format!("failed fsync on staged target {}: {e}", tmp_path.display()))?;
        drop(inner_file);

        fs::rename(&tmp_path, target_file_path).map_err(|e| {
            format!(
                "failed atomic rename {} -> {}: {e}",
                tmp_path.display(),
                target_file_path.display()
            )
        })?;
        sync_parent_dir(target_file_path);

        Ok(PatchApplyStats {
            origin_md5_upper,
            result_md5_upper,
            target_bytes_written,
            windows_decoded,
            fallback_seeks,
        })
    })();

    if outcome.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    outcome
}

/// Writes a full replacement file (`NewPathInfo`) while computing & verifying its MD5 in flight,
/// followed by `fsync` + atomic `rename`.
pub fn write_verified_new_file<R: Read>(
    reader: R,
    target_file_path: &Path,
    expected_md5: Option<&str>,
    stream_buffer_bytes: usize,
) -> Result<(String, u64), String> {
    write_verified_new_file_with_hook(
        reader,
        target_file_path,
        expected_md5,
        stream_buffer_bytes,
        |_| {},
    )
}

/// Writes a full replacement file (`NewPathInfo`) while reporting cumulative written bytes
/// (`on_written_bytes`) and verifying its MD5 before `fsync` + atomic `rename`.
pub fn write_verified_new_file_with_hook<R: Read, F: FnMut(u64)>(
    mut reader: R,
    target_file_path: &Path,
    expected_md5: Option<&str>,
    stream_buffer_bytes: usize,
    mut on_written_bytes: F,
) -> Result<(String, u64), String> {
    let buf_cap = stream_buffer_bytes.max(64 * 1024);
    if let Some(parent) = target_file_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!("failed creating target directory {}: {e}", parent.display())
            })?;
        }
    }
    let existing_perms = fs::metadata(target_file_path).ok().map(|m| m.permissions());
    let (tmp_file, tmp_path) = create_exclusive_patch_temp_file(target_file_path)?;

    let res = (|| -> Result<(String, u64), String> {
        let mut writer = HashingTargetWriter::new(BufWriter::with_capacity(buf_cap, tmp_file));
        let mut chunk = vec![0u8; buf_cap.min(1024 * 1024)];
        let mut cumulative = 0u64;
        let mut last_reported = 0u64;
        loop {
            let n = reader
                .read(&mut chunk)
                .map_err(|e| format!("error reading archive entry: {e}"))?;
            if n == 0 {
                break;
            }
            writer
                .write_all(&chunk[..n])
                .map_err(|e| format!("error writing {}: {e}", tmp_path.display()))?;
            cumulative += n as u64;
            if cumulative - last_reported >= 2 * 1024 * 1024 {
                last_reported = cumulative;
                on_written_bytes(cumulative);
            }
        }
        on_written_bytes(cumulative);
        let (buf_writer, actual_md5, written) = writer.finalize()?;
        if let Some(exp) = expected_md5.map(str::trim).filter(|s| !s.is_empty()) {
            if !actual_md5.eq_ignore_ascii_case(exp) {
                return Err(format!(
                    "New file MD5 mismatch on {}: expected {}, got {}",
                    target_file_path.display(),
                    exp.to_ascii_uppercase(),
                    actual_md5
                ));
            }
        }
        let inner = buf_writer
            .into_inner()
            .map_err(|e| format!("flush error on {}: {e}", tmp_path.display()))?;
        if let Some(perms) = existing_perms {
            let _ = inner.set_permissions(perms);
        }
        inner
            .sync_all()
            .map_err(|e| format!("fsync error on {}: {e}", tmp_path.display()))?;
        drop(inner);
        fs::rename(&tmp_path, target_file_path)
            .map_err(|e| format!("rename error onto {}: {e}", target_file_path.display()))?;
        sync_parent_dir(target_file_path);
        Ok((actual_md5, written))
    })();

    if res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    res
}

/// Best-effort `fsync` on `target`'s parent directory so atomic `rename` directory entries
/// are persisted to storage media in crash-safe commit order.
pub fn sync_parent_dir(target: &Path) {
    if let Some(parent) = target.parent() {
        let dir_path = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if let Ok(dir) = File::open(dir_path) {
            let _ = dir.sync_all();
        }
    }
}

pub fn temp_patch_path_for(target: &Path) -> PathBuf {
    let mut name = OsString::from(".");
    if let Some(fname) = target.file_name() {
        name.push(fname);
    } else {
        name.push("patch");
    }
    name.push(".sharlayan.tmp");
    match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    }
}

/// Creates a unique per-invocation temporary file (`O_CREAT | O_EXCL`) in `target`'s directory
/// so concurrent writers or stale symlinks can never interleave or clobber inodes.
pub fn create_exclusive_patch_temp_file(target: &Path) -> Result<(File, PathBuf), String> {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    for attempt in 0..32u32 {
        let seq = PATCH_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut name = OsString::from(".");
        if let Some(fname) = target.file_name() {
            name.push(fname);
        } else {
            name.push("patch");
        }
        name.push(format!(".{pid}.{seq}.{nanos:08x}.{attempt}.sharlayan.tmp"));
        let candidate = match target.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join(&name),
            _ => PathBuf::from(&name),
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((file, candidate)),
            Err(ref e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "failed creating exclusive staging file {}: {e}",
                    candidate.display()
                ));
            }
        }
    }
    Err(format!(
        "exhausted retries creating exclusive staging file for {}",
        target.display()
    ))
}

/// Pure in-memory / generic stream VCDIFF decoder exposed for unit tests and embedded deltas.
pub fn decode_vcdiff_in_memory(origin: &[u8], mut delta: &[u8]) -> Result<Vec<u8>, String> {
    struct SliceSource<'a>(&'a [u8]);
    impl SourceWindowProvider for SliceSource<'_> {
        fn read_source_segment(&mut self, pos: u64, len: usize, out: &mut Vec<u8>) -> Result<(), String> {
            let start = usize::try_from(pos).map_err(|_| "source offset overflow")?;
            let end = start.checked_add(len).ok_or("source end overflow")?;
            if end > self.0.len() {
                return Err("VCDIFF source window exceeds origin slice".to_string());
            }
            out.clear();
            out.extend_from_slice(&self.0[start..end]);
            Ok(())
        }
    }
    let mut src = SliceSource(origin);
    let mut target = Vec::new();
    decode_vcdiff_stream(&mut src, &mut delta, &mut target, SLIDING_RETENTION_BYTES)?;
    Ok(target)
}

trait SourceWindowProvider {
    fn read_source_segment(&mut self, pos: u64, len: usize, out: &mut Vec<u8>) -> Result<(), String>;
}

struct SequentialHashingSource<'a, F> {
    seq_file: File,
    origin_path: &'a Path,
    hasher: Md5Hasher,
    stream_cursor: u64,
    last_reported_cursor: u64,
    on_cursor: &'a mut F,
    eof_reached: bool,
    window_start: u64,
    window_ring: VecDeque<u8>,
    retention_bytes: usize,
    io_buf: Vec<u8>,
    fallback_file: Option<File>,
    fallback_seeks: usize,
}

impl<'a, F: FnMut(u64)> SequentialHashingSource<'a, F> {
    fn new(
        seq_file: File,
        origin_path: &'a Path,
        stream_buf_bytes: usize,
        retention_bytes: usize,
        on_cursor: &'a mut F,
    ) -> Self {
        Self {
            seq_file,
            origin_path,
            hasher: Md5Hasher::new(),
            stream_cursor: 0,
            last_reported_cursor: 0,
            on_cursor,
            eof_reached: false,
            window_start: 0,
            window_ring: VecDeque::new(),
            retention_bytes,
            io_buf: vec![0u8; stream_buf_bytes.min(4 * 1024 * 1024)],
            fallback_file: None,
            fallback_seeks: 0,
        }
    }

    fn maybe_report_progress(&mut self, force: bool) {
        if force || self.stream_cursor - self.last_reported_cursor >= 2 * 1024 * 1024 {
            self.last_reported_cursor = self.stream_cursor;
            (self.on_cursor)(self.stream_cursor);
        }
    }

    fn advance_until(&mut self, target_end: u64, min_keep_offset: u64) -> Result<(), String> {
        while !self.eof_reached && self.stream_cursor < target_end {
            let n = self
                .seq_file
                .read(&mut self.io_buf)
                .map_err(|e| format!("error reading origin {}: {e}", self.origin_path.display()))?;
            if n == 0 {
                self.eof_reached = true;
                break;
            }
            let chunk = &self.io_buf[..n];
            self.hasher.update(chunk);

            // Evict old bytes before `min_keep_offset` (keeping up to `self.retention_bytes`)
            let retain_floor = min_keep_offset.saturating_sub(self.retention_bytes as u64);
            if self.window_start < retain_floor {
                let drop_n = ((retain_floor - self.window_start) as usize).min(self.window_ring.len());
                self.window_ring.drain(..drop_n);
                self.window_start += drop_n as u64;
            }

            // If window_ring was completely drained and cursor jumped ahead, align window_start
            if self.window_ring.is_empty() {
                self.window_start = self.stream_cursor;
            }

            let next_cursor = self.stream_cursor + n as u64;
            if next_cursor <= retain_floor {
                self.window_ring.clear();
                self.window_start = next_cursor;
            } else {
                self.window_ring.extend(chunk.iter().copied());
            }
            self.stream_cursor = next_cursor;
            self.maybe_report_progress(false);
        }
        Ok(())
    }

    fn drain_remaining_for_hash(&mut self) -> Result<(), String> {
        self.window_ring.clear();
        while !self.eof_reached {
            let n = self
                .seq_file
                .read(&mut self.io_buf)
                .map_err(|e| format!("error hashing tail of {}: {e}", self.origin_path.display()))?;
            if n == 0 {
                self.eof_reached = true;
                break;
            }
            self.hasher.update(&self.io_buf[..n]);
            self.stream_cursor += n as u64;
            self.maybe_report_progress(false);
        }
        self.maybe_report_progress(true);
        Ok(())
    }

    fn finalize(self) -> (String, usize) {
        (self.hasher.finalize_upper_hex(), self.fallback_seeks)
    }
}

impl<F: FnMut(u64)> SourceWindowProvider for SequentialHashingSource<'_, F> {
    fn read_source_segment(&mut self, pos: u64, len: usize, out: &mut Vec<u8>) -> Result<(), String> {
        out.clear();
        if len == 0 {
            return Ok(());
        }
        let end = pos
            .checked_add(len as u64)
            .ok_or_else(|| "source window offset overflow".to_string())?;

        if pos >= self.window_start {
            self.advance_until(end, pos)?;
            let ring_end = self.window_start + self.window_ring.len() as u64;
            if pos >= self.window_start && end <= ring_end {
                let rel_start = (pos - self.window_start) as usize;
                out.reserve(len);
                let (s1, s2) = self.window_ring.as_slices();
                if rel_start + len <= s1.len() {
                    out.extend_from_slice(&s1[rel_start..rel_start + len]);
                } else if rel_start >= s1.len() {
                    let s2_off = rel_start - s1.len();
                    out.extend_from_slice(&s2[s2_off..s2_off + len]);
                } else {
                    let first_part = s1.len() - rel_start;
                    out.extend_from_slice(&s1[rel_start..]);
                    out.extend_from_slice(&s2[..len - first_part]);
                }
                return Ok(());
            }
            if self.eof_reached && end > self.stream_cursor {
                return Err(format!(
                    "VCDIFF source window ({pos}..{end}) exceeds origin file size ({})",
                    self.stream_cursor
                ));
            }
        }

        // Rare non-monotonic backward jump beyond 16 MiB retention: use secondary read handle
        // while keeping `self.seq_file` strictly sequential for `OldMd5Hasher`!
        self.fallback_seeks += 1;
        if self.fallback_file.is_none() {
            self.fallback_file = Some(File::open(self.origin_path).map_err(|e| {
                format!("failed opening fallback handle on {}: {e}", self.origin_path.display())
            })?);
        }
        let fb = self.fallback_file.as_mut().unwrap();
        fb.seek(SeekFrom::Start(pos))
            .map_err(|e| format!("fallback seek failed on {}: {e}", self.origin_path.display()))?;
        out.resize(len, 0);
        fb.read_exact(out)
            .map_err(|e| format!("fallback read failed on {}: {e}", self.origin_path.display()))
    }
}

struct HashingTargetWriter<W: Write> {
    inner: W,
    hasher: Md5Hasher,
    written: u64,
}

impl<W: Write> HashingTargetWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Md5Hasher::new(),
            written: 0,
        }
    }

    fn finalize(mut self) -> Result<(W, String, u64), String> {
        self.inner
            .flush()
            .map_err(|e| format!("failed flushing target writer: {e}"))?;
        Ok((self.inner, self.hasher.finalize_upper_hex(), self.written))
    }
}

impl<W: Write> Write for HashingTargetWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Compute New MD5 BEFORE writing bytes to disk!
        self.hasher.update(buf);
        self.inner.write_all(buf)?;
        self.written += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

// ============================================================================
// RFC 3284 + xdelta3 (`VCD_ADLER32`) Streaming Window Decoder
// ============================================================================

#[derive(Clone, Copy)]
enum VcdOp {
    Noop,
    Add { size: u8 },
    Run,
    Copy { size: u8, mode: u8 },
}

const DEFAULT_CODE_TABLE: [(VcdOp, VcdOp); 256] = build_default_code_table();

const fn build_default_code_table() -> [(VcdOp, VcdOp); 256] {
    let mut table = [(VcdOp::Noop, VcdOp::Noop); 256];
    table[0] = (VcdOp::Run, VcdOp::Noop);

    // Entries 1..=18: ADD sizes 0, 1..=17
    table[1] = (VcdOp::Add { size: 0 }, VcdOp::Noop);
    let mut idx = 2usize;
    let mut s = 1u8;
    while s <= 17 {
        table[idx] = (VcdOp::Add { size: s }, VcdOp::Noop);
        idx += 1;
        s += 1;
    }

    // Entries 19..=162: COPY modes 0..=8, sizes 0, 4..=18
    let mut mode = 0u8;
    while mode <= 8 {
        table[idx] = (VcdOp::Copy { size: 0, mode }, VcdOp::Noop);
        idx += 1;
        let mut cs = 4u8;
        while cs <= 18 {
            table[idx] = (VcdOp::Copy { size: cs, mode }, VcdOp::Noop);
            idx += 1;
            cs += 1;
        }
        mode += 1;
    }

    // Entries 163..=234: modes 0..=5, ADD(1..=4) + COPY(4..=6)
    mode = 0;
    while mode <= 5 {
        let mut add_s = 1u8;
        while add_s <= 4 {
            let mut copy_s = 4u8;
            while copy_s <= 6 {
                table[idx] = (
                    VcdOp::Add { size: add_s },
                    VcdOp::Copy { size: copy_s, mode },
                );
                idx += 1;
                copy_s += 1;
            }
            add_s += 1;
        }
        mode += 1;
    }

    // Entries 235..=246: modes 6..=8, ADD(1..=4) + COPY(4)
    mode = 6;
    while mode <= 8 {
        let mut add_s = 1u8;
        while add_s <= 4 {
            table[idx] = (VcdOp::Add { size: add_s }, VcdOp::Copy { size: 4, mode });
            idx += 1;
            add_s += 1;
        }
        mode += 1;
    }

    // Entries 247..=255: modes 0..=8, COPY(4) + ADD(1)
    mode = 0;
    while mode <= 8 {
        table[idx] = (VcdOp::Copy { size: 4, mode }, VcdOp::Add { size: 1 });
        idx += 1;
        mode += 1;
    }

    table
}

struct AddrCache {
    near: [usize; 4],
    next_slot: usize,
    same: [usize; 768],
}

impl AddrCache {
    fn new() -> Self {
        Self {
            near: [0; 4],
            next_slot: 0,
            same: [0; 768],
        }
    }

    #[inline]
    fn reset(&mut self) {
        self.near = [0; 4];
        self.next_slot = 0;
        self.same.fill(0);
    }

    #[inline]
    fn update(&mut self, addr: usize) {
        self.near[self.next_slot] = addr;
        self.next_slot = (self.next_slot + 1) & 3;
        self.same[addr % 768] = addr;
    }

    fn decode(&mut self, addr_slice: &mut &[u8], here: usize, mode: u8) -> Result<usize, String> {
        let addr = match mode {
            0 => read_varint_usize_slice(addr_slice)?,
            1 => {
                let d = read_varint_usize_slice(addr_slice)?;
                here.checked_sub(d)
                    .ok_or_else(|| "VCD_HERE address underflow".to_string())?
            }
            2..=5 => {
                let m = (mode - 2) as usize;
                let d = read_varint_usize_slice(addr_slice)?;
                self.near[m]
                    .checked_add(d)
                    .ok_or_else(|| "VCD_NEAR address overflow".to_string())?
            }
            6..=8 => {
                let m = (mode - 6) as usize;
                let b = read_u8_slice(addr_slice)? as usize;
                self.same[m * 256 + b]
            }
            _ => return Err(format!("invalid VCDIFF address mode {mode}")),
        };
        self.update(addr);
        Ok(addr)
    }
}

fn decode_vcdiff_stream<S: SourceWindowProvider, R: Read, W: Write>(
    source: &mut S,
    raw_delta: R,
    out: &mut W,
    retention_bytes: usize,
) -> Result<usize, String> {
    let mut delta = io::BufReader::with_capacity(256 * 1024, raw_delta);
    let mut magic = [0u8; 4];
    delta
        .read_exact(&mut magic)
        .map_err(|e| format!("failed reading VCDIFF header: {e}"))?;
    if magic != VCDIFF_MAGIC {
        return Err(format!("invalid VCDIFF magic: {magic:02X?}"));
    }

    let hdr_indicator = read_u8_reader(&mut delta)?
        .ok_or_else(|| "unexpected EOF in VCDIFF Hdr_Indicator".to_string())?;
    if hdr_indicator & VCD_DECOMPRESS != 0 {
        return Err("unsupported VCDIFF secondary compressor (VCD_DECOMPRESS)".to_string());
    }
    if hdr_indicator & VCD_CODETABLE != 0 {
        return Err("unsupported VCDIFF custom code table (VCD_CODETABLE)".to_string());
    }
    if hdr_indicator & VCD_APPHEADER != 0 {
        let app_len = read_varint_u64_reader(&mut delta)?;
        skip_exact(&mut delta, app_len)?;
    }

    let mut cache = AddrCache::new();
    let mut src_buf = Vec::new();
    let mut delta_win_buf = Vec::new();
    let mut target_win = Vec::new();
    let mut recent_targets: VecDeque<u8> = VecDeque::with_capacity(retention_bytes + 65536);
    let mut target_stream_offset: u64 = 0;
    let mut windows_count = 0usize;

    while let Some(win_indicator) = read_u8_reader(&mut delta)? {
        src_buf.clear();
        if win_indicator & (WIN_VCD_SOURCE | WIN_VCD_TARGET) != 0 {
            let seg_len_u64 = read_varint_u64_reader(&mut delta)?;
            let seg_pos = read_varint_u64_reader(&mut delta)?;
            let seg_len = usize::try_from(seg_len_u64)
                .map_err(|_| "VCDIFF segment length exceeds usize".to_string())?;
            if seg_len > 256 * 1024 * 1024 {
                return Err(format!("VCDIFF segment length {seg_len} exceeds 256 MiB safety cap"));
            }

            if win_indicator & WIN_VCD_SOURCE != 0 {
                source.read_source_segment(seg_pos, seg_len, &mut src_buf)?;
            } else {
                // VCD_TARGET: copy from previously decoded target output ring buffer
                let rel_base = target_stream_offset.saturating_sub(recent_targets.len() as u64);
                let end_pos = seg_pos
                    .checked_add(seg_len as u64)
                    .ok_or("VCD_TARGET end overflow")?;
                if seg_pos < rel_base || end_pos > target_stream_offset {
                    return Err("VCD_TARGET segment outside retained target window".to_string());
                }
                let start = (seg_pos - rel_base) as usize;
                src_buf.reserve(seg_len);
                let (s1, s2) = recent_targets.as_slices();
                if start + seg_len <= s1.len() {
                    src_buf.extend_from_slice(&s1[start..start + seg_len]);
                } else if start >= s1.len() {
                    let s2_off = start - s1.len();
                    src_buf.extend_from_slice(&s2[s2_off..s2_off + seg_len]);
                } else {
                    let first_part = s1.len() - start;
                    src_buf.extend_from_slice(&s1[start..]);
                    src_buf.extend_from_slice(&s2[..seg_len - first_part]);
                }
            }
        }

        let delta_enc_len_u64 = read_varint_u64_reader(&mut delta)?;
        let delta_enc_len = usize::try_from(delta_enc_len_u64)
            .map_err(|_| "VCDIFF delta encoding length overflow".to_string())?;
        if delta_enc_len > 256 * 1024 * 1024 {
            return Err(format!(
                "VCDIFF delta encoding length {delta_enc_len} exceeds 256 MiB safety cap"
            ));
        }

        delta_win_buf.resize(delta_enc_len, 0);
        delta
            .read_exact(&mut delta_win_buf)
            .map_err(|e| format!("unexpected EOF reading VCDIFF delta window: {e}"))?;

        let mut cursor: &[u8] = &delta_win_buf;
        let target_win_len = read_varint_usize_slice(&mut cursor)?;
        const MAX_VCD_TARGET_WIN_LEN: usize = 64 * 1024 * 1024;
        if target_win_len > MAX_VCD_TARGET_WIN_LEN {
            return Err(format!(
                "VCDIFF target window length {target_win_len} exceeds 64 MiB safety cap"
            ));
        }

        let delta_indicator = read_u8_slice(&mut cursor)?;
        if delta_indicator != 0 {
            return Err(format!(
                "unsupported VCDIFF Delta_Indicator 0x{delta_indicator:02X}"
            ));
        }

        let data_len = read_varint_usize_slice(&mut cursor)?;
        let inst_len = read_varint_usize_slice(&mut cursor)?;
        let addr_len = read_varint_usize_slice(&mut cursor)?;

        let expected_adler = if win_indicator & WIN_VCD_ADLER32 != 0 {
            if cursor.len() < 4 {
                return Err("truncated VCD_ADLER32 checksum in delta window".to_string());
            }
            let chk = u32::from_be_bytes([cursor[0], cursor[1], cursor[2], cursor[3]]);
            cursor = &cursor[4..];
            Some(chk)
        } else {
            None
        };

        let sections_total = data_len
            .checked_add(inst_len)
            .and_then(|v| v.checked_add(addr_len))
            .ok_or_else(|| "VCDIFF section lengths overflow".to_string())?;
        if cursor.len() != sections_total {
            return Err(format!(
                "VCDIFF section length mismatch: remaining={} vs data+inst+addr={sections_total}",
                cursor.len()
            ));
        }

        let mut data_sec = &cursor[..data_len];
        let mut inst_sec = &cursor[data_len..data_len + inst_len];
        let mut addr_sec = &cursor[data_len + inst_len..];

        cache.reset();
        target_win.clear();
        target_win.reserve(target_win_len.min(64 * 1024));

        while !inst_sec.is_empty() {
            let opcode = read_u8_slice(&mut inst_sec)?;
            let (op1, op2) = DEFAULT_CODE_TABLE[opcode as usize];
            execute_vcd_op(
                op1,
                target_win_len,
                &src_buf,
                &mut target_win,
                &mut data_sec,
                &mut inst_sec,
                &mut addr_sec,
                &mut cache,
            )?;
            execute_vcd_op(
                op2,
                target_win_len,
                &src_buf,
                &mut target_win,
                &mut data_sec,
                &mut inst_sec,
                &mut addr_sec,
                &mut cache,
            )?;
        }

        if target_win.len() != target_win_len {
            return Err(format!(
                "VCDIFF decoded window size {} != declared {target_win_len}",
                target_win.len()
            ));
        }

        if let Some(exp_chk) = expected_adler {
            let actual_chk = adler2::adler32_slice(&target_win);
            if actual_chk != exp_chk {
                return Err(format!(
                    "xdelta3 window Adler32 mismatch: expected 0x{exp_chk:08x}, got 0x{actual_chk:08x}"
                ));
            }
        }

        out.write_all(&target_win)
            .map_err(|e| format!("failed writing decoded VCDIFF target window: {e}"))?;

        target_stream_offset += target_win.len() as u64;
        if target_win.len() >= retention_bytes {
            recent_targets.clear();
            recent_targets.extend(
                target_win[target_win.len() - retention_bytes..]
                    .iter()
                    .copied(),
            );
        } else {
            let needed_free = (recent_targets.len() + target_win.len())
                .saturating_sub(retention_bytes);
            if needed_free > 0 {
                recent_targets.drain(..needed_free);
            }
            recent_targets.extend(target_win.iter().copied());
        }
        windows_count += 1;
    }

    Ok(windows_count)
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn execute_vcd_op(
    op: VcdOp,
    target_win_cap: usize,
    src_buf: &[u8],
    target_win: &mut Vec<u8>,
    data_sec: &mut &[u8],
    inst_sec: &mut &[u8],
    addr_sec: &mut &[u8],
    cache: &mut AddrCache,
) -> Result<(), String> {
    let remaining_cap = target_win_cap.saturating_sub(target_win.len());
    match op {
        VcdOp::Noop => Ok(()),
        VcdOp::Add { size } => {
            let len = if size == 0 {
                read_varint_usize_slice(inst_sec)?
            } else {
                size as usize
            };
            if len > remaining_cap {
                return Err(format!(
                    "VCDIFF ADD length {len} exceeds remaining target window capacity {remaining_cap}"
                ));
            }
            if data_sec.len() < len {
                return Err("VCDIFF ADD overran data section".to_string());
            }
            target_win.extend_from_slice(&data_sec[..len]);
            *data_sec = &data_sec[len..];
            Ok(())
        }
        VcdOp::Run => {
            let len = read_varint_usize_slice(inst_sec)?;
            if len > remaining_cap {
                return Err(format!(
                    "VCDIFF RUN length {len} exceeds remaining target window capacity {remaining_cap}"
                ));
            }
            let byte = read_u8_slice(data_sec)?;
            target_win.resize(target_win.len() + len, byte);
            Ok(())
        }
        VcdOp::Copy { size, mode } => {
            let len = if size == 0 {
                read_varint_usize_slice(inst_sec)?
            } else {
                size as usize
            };
            if len > remaining_cap {
                return Err(format!(
                    "VCDIFF COPY length {len} exceeds remaining target window capacity {remaining_cap}"
                ));
            }
            let here = src_buf.len() + target_win.len();
            let mut addr = cache.decode(addr_sec, here, mode)?;
            let src_len = src_buf.len();

            if addr
                .checked_add(len)
                .map(|end| end <= src_len)
                .unwrap_or(false)
            {
                // Fast slice copy directly from source segment
                target_win.extend_from_slice(&src_buf[addr..addr + len]);
            } else {
                target_win.reserve(len);
                for _ in 0..len {
                    let b = if addr < src_len {
                        src_buf[addr]
                    } else {
                        let t_idx = addr - src_len;
                        *target_win
                            .get(t_idx)
                            .ok_or_else(|| "VCDIFF COPY address out of bounds".to_string())?
                    };
                    target_win.push(b);
                    addr += 1;
                }
            }
            Ok(())
        }
    }
}

fn read_u8_reader<R: Read>(r: &mut R) -> Result<Option<u8>, String> {
    let mut b = [0u8; 1];
    match r.read(&mut b) {
        Ok(0) => Ok(None),
        Ok(_) => Ok(Some(b[0])),
        Err(e) => Err(format!("I/O error reading VCDIFF byte: {e}")),
    }
}

fn read_varint_u64_reader<R: Read>(r: &mut R) -> Result<u64, String> {
    let mut acc = 0u64;
    for _ in 0..10 {
        let b = read_u8_reader(r)?
            .ok_or_else(|| "unexpected EOF in VCDIFF varint".to_string())?;
        if acc > (u64::MAX >> 7) {
            return Err("VCDIFF varint overflow".to_string());
        }
        acc = (acc << 7) | ((b & 0x7F) as u64);
        if b & 0x80 == 0 {
            return Ok(acc);
        }
    }
    Err("VCDIFF varint too long".to_string())
}

fn skip_exact<R: Read>(r: &mut R, mut n: u64) -> Result<(), String> {
    let mut scratch = [0u8; 4096];
    while n > 0 {
        let to_read = n.min(scratch.len() as u64) as usize;
        let got = r
            .read(&mut scratch[..to_read])
            .map_err(|e| format!("failed skipping VCDIFF app header: {e}"))?;
        if got == 0 {
            return Err("unexpected EOF skipping VCDIFF app header".to_string());
        }
        n -= got as u64;
    }
    Ok(())
}

#[inline]
fn read_u8_slice(s: &mut &[u8]) -> Result<u8, String> {
    let (&first, rest) = s
        .split_first()
        .ok_or_else(|| "unexpected EOF in VCDIFF window slice".to_string())?;
    *s = rest;
    Ok(first)
}

#[inline]
fn read_varint_usize_slice(s: &mut &[u8]) -> Result<usize, String> {
    let mut acc = 0usize;
    for _ in 0..10 {
        let b = read_u8_slice(s)?;
        if acc > (usize::MAX >> 7) {
            return Err("VCDIFF slice varint overflow".to_string());
        }
        acc = (acc << 7) | ((b & 0x7F) as usize);
        if b & 0x80 == 0 {
            return Ok(acc);
        }
    }
    Err("VCDIFF slice varint too long".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::process::Command;

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    fn push_vcd_varint(out: &mut Vec<u8>, mut val: u64) {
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

    enum SynthOp<'a> {
        Add(&'a [u8]),
        Run { len: usize, byte: u8 },
        CopySelf { addr: usize, len: usize },
    }

    struct SynthVcdiffBuilder {
        bytes: Vec<u8>,
    }

    impl SynthVcdiffBuilder {
        fn new() -> Self {
            let mut bytes = Vec::from(VCDIFF_MAGIC);
            bytes.push(0x00); // Hdr_Indicator = 0
            Self { bytes }
        }

        fn add_window(
            &mut self,
            win_kind: u8, // 0, WIN_VCD_SOURCE, or WIN_VCD_TARGET
            seg_pos: u64,
            seg_len: usize,
            expected_target_window: &[u8],
            ops: &[SynthOp<'_>],
        ) {
            let mut data_sec = Vec::new();
            let mut inst_sec = Vec::new();
            let mut addr_sec = Vec::new();

            for op in ops {
                match *op {
                    SynthOp::Add(slice) => {
                        inst_sec.push(1); // ADD(size=0)
                        push_vcd_varint(&mut inst_sec, slice.len() as u64);
                        data_sec.extend_from_slice(slice);
                    }
                    SynthOp::Run { len, byte } => {
                        inst_sec.push(0); // RUN
                        push_vcd_varint(&mut inst_sec, len as u64);
                        data_sec.push(byte);
                    }
                    SynthOp::CopySelf { addr, len } => {
                        inst_sec.push(19); // COPY(size=0, mode=0 VCD_SELF)
                        push_vcd_varint(&mut inst_sec, len as u64);
                        push_vcd_varint(&mut addr_sec, addr as u64);
                    }
                }
            }

            let mut delta_enc = Vec::new();
            push_vcd_varint(&mut delta_enc, expected_target_window.len() as u64);
            delta_enc.push(0x00); // Delta_Indicator = 0
            push_vcd_varint(&mut delta_enc, data_sec.len() as u64);
            push_vcd_varint(&mut delta_enc, inst_sec.len() as u64);
            push_vcd_varint(&mut delta_enc, addr_sec.len() as u64);

            let adler = adler2::adler32_slice(expected_target_window);
            delta_enc.extend_from_slice(&adler.to_be_bytes());
            delta_enc.extend_from_slice(&data_sec);
            delta_enc.extend_from_slice(&inst_sec);
            delta_enc.extend_from_slice(&addr_sec);

            let win_ind = win_kind | WIN_VCD_ADLER32;
            self.bytes.push(win_ind);
            if win_kind != 0 {
                push_vcd_varint(&mut self.bytes, seg_len as u64);
                push_vcd_varint(&mut self.bytes, seg_pos);
            }
            push_vcd_varint(&mut self.bytes, delta_enc.len() as u64);
            self.bytes.extend_from_slice(&delta_enc);
        }

        fn finish(self) -> Vec<u8> {
            self.bytes
        }
    }

    fn deterministic_bytes(seed: u64, len: usize) -> Vec<u8> {
        let mut s = seed ^ 0x9E37_79B9_7F4A_7C15;
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            out.push((s & 0xFF) as u8);
        }
        out
    }

    #[test]
    fn decodes_real_ffxivgame_ver_xdelta3_and_verifies_1read3compute_md5() {
        // Real 27-byte `Pkg\game\ffxivgame.ver.delta` from CN 0.0.0.30 -> 0.0.0.31 patch!
        let real_delta: [u8; 27] = [
            0xd6, 0xc3, 0xc4, 0x00, 0x00, 0x05, 0x14, 0x00, 0x12, 0x14, 0x00, 0x04, 0x03, 0x02,
            0x28, 0x0c, 0x03, 0xc8, 0x31, 0x2e, 0x30, 0x33, 0x16, 0x05, 0x1a, 0x00, 0x0a,
        ];
        let origin = b"2026.10.06.0000.0000";
        let expected_target = b"2026.11.03.0000.0000";

        let decoded = decode_vcdiff_in_memory(origin, &real_delta).unwrap();
        assert_eq!(decoded, expected_target);

        let dir = PathBuf::from(format!(
            "/tmp/sharlayan-1read3compute-unit-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ver_file = dir.join("ffxivgame.ver");
        fs::write(&ver_file, origin).unwrap();

        let orig_md5 = Md5Hasher::digest_upper_hex(origin);
        let res_md5 = Md5Hasher::digest_upper_hex(expected_target);

        let stats = apply_xdelta3_file_1read3compute(
            &ver_file,
            &real_delta[..],
            &ver_file,
            Some(&orig_md5),
            Some(&res_md5),
            64 * 1024,
        )
        .unwrap();

        assert_eq!(stats.fallback_seeks, 0);
        assert_eq!(stats.windows_decoded, 1);
        assert_eq!(fs::read(&ver_file).unwrap(), expected_target);

        // Corrupted origin MD5 must abort without modifying target!
        let bad = apply_xdelta3_file_1read3compute(
            &ver_file,
            &real_delta[..],
            &ver_file,
            Some("00000000000000000000000000000000"),
            Some(&res_md5),
            64 * 1024,
        );
        assert!(bad.is_err());
        assert_eq!(fs::read(&ver_file).unwrap(), expected_target);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tortures_sliding_window_eviction_vcd_target_wrap_and_atomic_rollback() {
        let dir = PathBuf::from(format!(
            "/tmp/sharlayan-hydration-torture-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 512 KiB origin with a tight 64 KiB sliding retention cap to stress multi-window eviction!
        let retention = 64 * 1024;
        let origin = deterministic_bytes(0xFA14_7001, 512 * 1024);
        let orig_md5 = Md5Hasher::digest_upper_hex(&origin);
        let orig_sha256 = sha256_hex(&origin);

        // --------------------------------------------------------------------
        // Case A: 8 overlapping sequential windows -> 0 fallback seeks!
        // --------------------------------------------------------------------
        let mut seq_builder = SynthVcdiffBuilder::new();
        let mut oracle_seq = Vec::new();
        let inserted_banner = b"SHARLAYAN_QA_INJECTED_HEADER_BLOCK";
        for w in 0..8usize {
            let seg_pos = (w * 56 * 1024) as u64;
            let seg_len = 64 * 1024;
            let src_slice = &origin[seg_pos as usize..seg_pos as usize + seg_len];

            let mut win_out = Vec::new();
            win_out.extend_from_slice(&src_slice[..16 * 1024]);
            win_out.extend_from_slice(inserted_banner);
            win_out.resize(win_out.len() + 512, (w as u8) ^ 0xA5);
            win_out.extend_from_slice(&src_slice[20 * 1024..48 * 1024]);

            seq_builder.add_window(
                WIN_VCD_SOURCE,
                seg_pos,
                seg_len,
                &win_out,
                &[
                    SynthOp::CopySelf {
                        addr: 0,
                        len: 16 * 1024,
                    },
                    SynthOp::Add(inserted_banner),
                    SynthOp::Run {
                        len: 512,
                        byte: (w as u8) ^ 0xA5,
                    },
                    SynthOp::CopySelf {
                        addr: 20 * 1024,
                        len: 28 * 1024,
                    },
                ],
            );
            oracle_seq.extend_from_slice(&win_out);
        }
        let seq_delta = seq_builder.finish();
        let oracle_seq_md5 = Md5Hasher::digest_upper_hex(&oracle_seq);
        let oracle_seq_sha256 = sha256_hex(&oracle_seq);

        let work_a = dir.join("case_a.dat");
        fs::write(&work_a, &origin).unwrap();
        let stats_a = apply_xdelta3_file_1read3compute_with_retention(
            &work_a,
            &seq_delta[..],
            &work_a,
            Some(&orig_md5),
            Some(&oracle_seq_md5),
            64 * 1024,
            retention,
            |_| {},
        )
        .expect("sequential multi-window hydration must succeed");
        assert_eq!(stats_a.windows_decoded, 8);
        assert_eq!(
            stats_a.fallback_seeks, 0,
            "overlapping forward windows within 64 KiB retention must incur 0 fallback seeks"
        );
        let hydrated_a = fs::read(&work_a).unwrap();
        assert_eq!(hydrated_a, oracle_seq);
        assert_eq!(sha256_hex(&hydrated_a), oracle_seq_sha256);
        assert!(!temp_patch_path_for(&work_a).exists());

        // --------------------------------------------------------------------
        // Case B: Long-range source eviction (`fallback_seeks >= 1`) + `WIN_VCD_TARGET`
        // ring-buffer wrap-around across `VecDeque` two-slice boundary!
        // --------------------------------------------------------------------
        let mut evict_builder = SynthVcdiffBuilder::new();
        let mut oracle_evict = Vec::new();

        // Emit 5 forward windows advancing past 360 KiB so offset 0..256 KiB is evicted
        // AND `recent_targets` wraps around its 64 KiB ring capacity multiple times.
        for w in 0..5usize {
            let seg_pos = (w * 72 * 1024) as u64;
            let seg_len = 40 * 1024;
            let src_slice = &origin[seg_pos as usize..seg_pos as usize + seg_len];
            evict_builder.add_window(
                WIN_VCD_SOURCE,
                seg_pos,
                seg_len,
                src_slice,
                &[SynthOp::CopySelf {
                    addr: 0,
                    len: seg_len,
                }],
            );
            oracle_evict.extend_from_slice(src_slice);
        }

        // Window 6: `WIN_VCD_TARGET` copying the trailing 48 KiB of already-emitted target bytes
        // (guaranteed to straddle `recent_targets` `VecDeque` internal wrap boundary!).
        let target_ref_pos = (oracle_evict.len() - 48 * 1024) as u64;
        let target_ref_slice = oracle_evict[target_ref_pos as usize..].to_vec();
        evict_builder.add_window(
            WIN_VCD_TARGET,
            target_ref_pos,
            48 * 1024,
            &target_ref_slice,
            &[SynthOp::CopySelf {
                addr: 0,
                len: 48 * 1024,
            }],
        );
        oracle_evict.extend_from_slice(&target_ref_slice);

        // Window 7: Long-range backward jump to `seg_pos = 0..24 KiB` (evicted long ago!),
        // forcing `SequentialHashingSource` to open `fallback_file`, seek to 0, while still
        // draining the remaining tail `392..512 KiB` cleanly for `OriginMD5`!
        let back_slice = &origin[0..24 * 1024];
        evict_builder.add_window(
            WIN_VCD_SOURCE,
            0,
            24 * 1024,
            back_slice,
            &[SynthOp::CopySelf {
                addr: 0,
                len: 24 * 1024,
            }],
        );
        oracle_evict.extend_from_slice(back_slice);

        let evict_delta = evict_builder.finish();
        let oracle_evict_md5 = Md5Hasher::digest_upper_hex(&oracle_evict);
        let oracle_evict_sha256 = sha256_hex(&oracle_evict);

        let work_b = dir.join("case_b.dat");
        fs::write(&work_b, &origin).unwrap();
        let stats_b = apply_xdelta3_file_1read3compute_with_retention(
            &work_b,
            &evict_delta[..],
            &work_b,
            Some(&orig_md5),
            Some(&oracle_evict_md5),
            64 * 1024,
            retention,
            |_| {},
        )
        .expect("eviction + VCD_TARGET wrap hydration must succeed");
        assert_eq!(stats_b.windows_decoded, 7);
        assert!(
            stats_b.fallback_seeks >= 1,
            "backward jump past 64 KiB retention must exercise fallback disk seek"
        );
        let hydrated_b = fs::read(&work_b).unwrap();
        assert_eq!(hydrated_b, oracle_evict);
        assert_eq!(sha256_hex(&hydrated_b), oracle_evict_sha256);

        // --------------------------------------------------------------------
        // Case C: Bit-flip corruption in delta must abort & preserve origin untouched!
        // --------------------------------------------------------------------
        let work_c = dir.join("case_c.dat");
        fs::write(&work_c, &origin).unwrap();
        let mut corrupted_delta = seq_delta.clone();
        let mid = corrupted_delta.len() / 2;
        corrupted_delta[mid] ^= 0x40;

        let err_adler = apply_xdelta3_file_1read3compute_with_retention(
            &work_c,
            &corrupted_delta[..],
            &work_c,
            Some(&orig_md5),
            Some(&oracle_seq_md5),
            64 * 1024,
            retention,
            |_| {},
        );
        assert!(err_adler.is_err(), "tampered delta stream must fail verification");
        assert_eq!(
            sha256_hex(&fs::read(&work_c).unwrap()),
            orig_sha256,
            "failed patch must leave original file 100% untouched"
        );
        assert!(
            !temp_patch_path_for(&work_c).exists(),
            "failed patch must clean up staging .sharlayan.tmp file"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn differential_oracle_against_system_xdelta3_cli() {
        let has_xdelta3 = Command::new("xdelta3")
            .arg("-V")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !has_xdelta3 {
            assert!(
                std::env::var_os("SHARLAYAN_CI_REQUIRE_XDELTA3").is_none(),
                "SHARLAYAN_CI_REQUIRE_XDELTA3=1 is set, but `xdelta3` CLI was not found on PATH"
            );
            return;
        }

        let dir = PathBuf::from(format!(
            "/tmp/sharlayan-xdelta3-cli-diff-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Build a 1.5 MiB synthetic `.dat` V1 and complex mutated V2:
        // - modified header
        // - 17 KiB mid-file insertion (shifts all downstream offsets)
        // - 32 KiB repetitive run block
        // - trailing 64 KiB block relocated from offset 0 (crosses 128 KiB test retention window!)
        let v1 = deterministic_bytes(0x2026_1208, 1536 * 1024);
        let mut v2 = Vec::with_capacity(1700 * 1024);
        v2.extend_from_slice(b"SHARLAYAN_XDELTA3_CLI_ORACLE_V2_MAGIC");
        v2.extend_from_slice(&v1[64..512 * 1024]);
        v2.extend_from_slice(&deterministic_bytes(0xCAFE_BABE, 17 * 1024));
        v2.extend_from_slice(&v1[512 * 1024..1024 * 1024]);
        v2.resize(v2.len() + 32 * 1024, 0x7E);
        v2.extend_from_slice(&v1[1024 * 1024..]);
        v2.extend_from_slice(&v1[0..64 * 1024]);

        let v1_path = dir.join("v1.dat");
        let v2_path = dir.join("v2_oracle.dat");
        fs::write(&v1_path, &v1).unwrap();
        fs::write(&v2_path, &v2).unwrap();

        let v1_md5 = Md5Hasher::digest_upper_hex(&v1);
        let v2_md5 = Md5Hasher::digest_upper_hex(&v2);
        let v2_sha256 = sha256_hex(&v2);

        // Test both default window sizing and multi-window `-B 524288 -W 65536`
        // (note: xdelta3's minimum `-B` XD3_MINSRCWINSZ is 524288 = 512 KiB).
        let flag_sets: &[&[&str]] = &[
            &["-e", "-f", "-S", "none"],
            &["-e", "-f", "-S", "none", "-B", "524288", "-W", "65536"],
        ];

        for (idx, flags) in flag_sets.iter().enumerate() {
            let delta_path = dir.join(format!("patch_{idx}.vcdiff"));
            let c_ref_path = dir.join(format!("c_ref_{idx}.dat"));
            let rust_work_path = dir.join(format!("rust_work_{idx}.dat"));

            let enc_status = Command::new("xdelta3")
                .args(*flags)
                .arg("-s")
                .arg(&v1_path)
                .arg(&v2_path)
                .arg(&delta_path)
                .status()
                .expect("invoke xdelta3 -e");
            assert!(enc_status.success(), "xdelta3 -e failed for flag set {idx}");

            // Decode with official C reference `xdelta3 -d`
            let dec_status = Command::new("xdelta3")
                .args(["-d", "-f", "-s"])
                .arg(&v1_path)
                .arg(&delta_path)
                .arg(&c_ref_path)
                .status()
                .expect("invoke xdelta3 -d");
            assert!(dec_status.success(), "xdelta3 -d failed for flag set {idx}");

            // Hydrate with Sharlayan 1-Read-3-Compute using tight 128 KiB sliding retention
            fs::copy(&v1_path, &rust_work_path).unwrap();
            let delta_file = File::open(&delta_path).unwrap();
            let stats = apply_xdelta3_file_1read3compute_with_retention(
                &rust_work_path,
                delta_file,
                &rust_work_path,
                Some(&v1_md5),
                Some(&v2_md5),
                64 * 1024,
                128 * 1024,
                |_| {},
            )
            .expect("Sharlayan 1-Read-3-Compute hydration must match xdelta3 CLI output");

            assert!(stats.windows_decoded >= 1);
            let rust_bytes = fs::read(&rust_work_path).unwrap();
            let c_ref_bytes = fs::read(&c_ref_path).unwrap();
            assert_eq!(rust_bytes, c_ref_bytes, "Rust output diverged from C xdelta3 -d");
            assert_eq!(rust_bytes, v2, "Rust output diverged from V2 ground-truth oracle");
            assert_eq!(sha256_hex(&rust_bytes), v2_sha256);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_malicious_vcdiff_huge_run_and_copy_without_unbounded_allocation() {
        fn push_varint(out: &mut Vec<u8>, mut val: u64) {
            let mut groups = [0u8; 10];
            let mut n = 0usize;
            groups[0] = (val & 0x7F) as u8;
            val >>= 7;
            n += 1;
            while val > 0 {
                groups[n] = ((val & 0x7F) as u8) | 0x80;
                val >>= 7;
                n += 1;
            }
            for i in (0..n).rev() {
                out.push(groups[i]);
            }
        }

        // 1. Craft VCDIFF stream declaring `target_win_len = 1` with opcode `0` (`RUN`, size=0 -> 1 TiB varint)
        let mut run_inst = vec![0u8]; // opcode 0 = (VcdOp::Run, VcdOp::Noop)
        push_varint(&mut run_inst, 1u64 << 40); // 1 TiB RUN!
        let run_data = vec![b'A'];

        let mut win_payload = Vec::new();
        push_varint(&mut win_payload, 1); // target_win_len = 1 byte!
        win_payload.push(0); // delta_indicator = 0
        push_varint(&mut win_payload, run_data.len() as u64);
        push_varint(&mut win_payload, run_inst.len() as u64);
        push_varint(&mut win_payload, 0); // addr_len = 0
        win_payload.extend_from_slice(&run_data);
        win_payload.extend_from_slice(&run_inst);

        let mut delta = vec![0xD6, 0xC3, 0xC4, 0x00, 0x00]; // VCDIFF magic + hdr_ind=0
        delta.push(0x00); // win_ind = 0 (no source segment)
        push_varint(&mut delta, win_payload.len() as u64);
        delta.extend_from_slice(&win_payload);

        let err = decode_vcdiff_in_memory(b"seed", &delta)
            .expect_err("1 TiB RUN inside 1-byte target window must fail before allocation");
        assert!(
            err.contains("exceeds remaining target window capacity"),
            "unexpected error: {err}"
        );

        // 2. Craft VCDIFF stream declaring `target_win_len = 2` with `COPY` (`opcode 19`, mode=0 SELF, size=0 -> 32 GiB)
        let mut copy_inst = vec![19u8]; // opcode 19 = (Copy { size: 0, mode: 0 }, Noop)
        push_varint(&mut copy_inst, 1u64 << 35); // 32 GiB COPY!
        let copy_addr = vec![0u8];

        let mut copy_win = Vec::new();
        push_varint(&mut copy_win, 2); // target_win_len = 2 bytes!
        copy_win.push(0);
        push_varint(&mut copy_win, 0);
        push_varint(&mut copy_win, copy_inst.len() as u64);
        push_varint(&mut copy_win, copy_addr.len() as u64);
        copy_win.extend_from_slice(&copy_inst);
        copy_win.extend_from_slice(&copy_addr);

        let mut copy_delta = vec![0xD6, 0xC3, 0xC4, 0x00, 0x00, 0x01]; // WIN_VCD_SOURCE = 1
        push_varint(&mut copy_delta, 4); // seg_len = 4
        push_varint(&mut copy_delta, 0); // seg_pos = 0
        push_varint(&mut copy_delta, copy_win.len() as u64);
        copy_delta.extend_from_slice(&copy_win);

        let err2 = decode_vcdiff_in_memory(b"seed", &copy_delta)
            .expect_err("32 GiB COPY inside 2-byte target window must fail before allocation");
        assert!(
            err2.contains("exceeds remaining target window capacity"),
            "unexpected error: {err2}"
        );

        // 3. 10-byte overflowing VCDIFF varint (`2^64 + 1`) must return overflow error instead of wrapping to 1!
        let overflow_varint = [0x82u8, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01];
        let mut cursor = io::Cursor::new(&overflow_varint[..]);
        assert!(
            read_varint_u64_reader(&mut cursor)
                .unwrap_err()
                .contains("overflow")
        );
        let mut slice_ref: &[u8] = &overflow_varint;
        assert!(
            read_varint_usize_slice(&mut slice_ref)
                .unwrap_err()
                .contains("overflow")
        );
    }

    #[test]
    fn concurrent_same_target_atomic_writes_never_interleave_or_leak_tmp_files() {
        let dir = std::env::temp_dir().join(format!(
            "sharlayan-concurrent-patch-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("0a0000.win32.dat0");

        let payload_a = vec![b'A'; 512 * 1024];
        let payload_b = vec![b'B'; 512 * 1024];
        let md5_a = Md5Hasher::digest_upper_hex(&payload_a);
        let md5_b = Md5Hasher::digest_upper_hex(&payload_b);

        std::thread::scope(|s| {
            for round in 0..8 {
                let t1 = target.clone();
                let t2 = target.clone();
                let pa = &payload_a;
                let pb = &payload_b;
                let ma = md5_a.as_str();
                let mb = md5_b.as_str();
                let h1 = s.spawn(move || {
                    write_verified_new_file(io::Cursor::new(pa), &t1, Some(ma), 64 * 1024).unwrap();
                    let _ = round;
                });
                let h2 = s.spawn(move || {
                    write_verified_new_file(io::Cursor::new(pb), &t2, Some(mb), 64 * 1024).unwrap();
                });
                h1.join().unwrap();
                h2.join().unwrap();

                let committed = fs::read(&target).unwrap();
                let committed_md5 = Md5Hasher::digest_upper_hex(&committed);
                assert!(
                    committed_md5 == md5_a || committed_md5 == md5_b,
                    "concurrent writes produced interleaved corrupted target!"
                );
            }
        });

        let entries: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["0a0000.win32.dat0".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }
}
