//! Zero-reread streaming "1-Read-3-Compute" (一读三算) RFC 3284 VCDIFF (`xdelta3`) patch pipeline.
//!
//! Architecture:
//! ```text
//! Old .dat (POSIX_FADV_SEQUENTIAL, single pass 0..EOF)
//!     ├──► [1] OldMd5Hasher (dedicated thread >= 16 MiB, verifies OriginMD5)
//!     └──► [2] Sliding Source Buffer ──► VCDIFF / xdelta3 Decoder (verifies XD3_ADLER32)
//!                                              ├──► [3] NewMd5Hasher (dedicated thread >= 16 MiB, verifies ResultMD5)
//!                                              └──► BufWriter(.sharlayan.tmp) ──► fsync ──► atomic rename
//! ```
//!
//! Half-duplex MicroSD `Better` (`注重质量`) one-way relay variant: Phase A streams the same
//! `OriginMD5` + VCDIFF merge + `ResultMD5` verification while staging the product into an
//! internal-SSD relay file (`<staging>/<target>.<unique>.merged`, zero writes on the SD card);
//! Phase B then copies it back beside the target as `.sharlayan.tmp` (zero reads on the SD card),
//! `fsync`s, atomically renames over the old file, and deletes the relay staging file.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use crc32fast::Hasher as Crc32Hasher;

use crate::md5::{advise_sequential_file, Md5Hasher};
use crate::storage::StorageKind;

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

/// Automatically offload `OriginMD5` and `ResultMD5` onto dedicated background threads when
/// the origin file is at least 16 MiB, eliminating serial dual-MD5 CPU stalls on large `.dat`
/// archives while avoiding thread-spawn overhead on tiny files.
const PIPELINED_MD5_THRESHOLD_BYTES: u64 = 16 * 1024 * 1024;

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

/// Applies an `xdelta3` / RFC 3284 delta stream (`delta_reader`) onto `old_file_path`,
/// offloading `OriginMD5` and `ResultMD5` onto two dedicated background threads with pooled
/// 1 MiB buffers so both MD5 streams run in parallel with VCDIFF decoding and disk I/O.
pub fn apply_xdelta3_file_1read3compute_pipelined<D: Read>(
    old_file_path: &Path,
    delta_reader: D,
    target_file_path: &Path,
    expected_origin_md5: Option<&str>,
    expected_result_md5: Option<&str>,
    stream_buffer_bytes: usize,
) -> Result<PatchApplyStats, String> {
    let mut noop = |_| {};
    apply_xdelta3_file_1read3compute_impl(
        old_file_path,
        delta_reader,
        target_file_path,
        None,
        expected_origin_md5,
        expected_result_md5,
        stream_buffer_bytes,
        SLIDING_RETENTION_BYTES,
        &mut noop,
        AsyncMd5Hasher::new(),
        AsyncMd5Hasher::new(),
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
    on_origin_cursor: F,
) -> Result<PatchApplyStats, String> {
    apply_1read3compute_auto_md5(
        old_file_path,
        delta_reader,
        target_file_path,
        None,
        expected_origin_md5,
        expected_result_md5,
        stream_buffer_bytes,
        retention_bytes,
        on_origin_cursor,
    )
}

/// One-way internal-SSD relay variant for half-duplex MicroSD targets (`Better` / `注重质量`):
///
/// - **Phase A (SD pure sequential read → NVMe merged write)**: streams `OriginMD5` + VCDIFF
///   merge + `ResultMD5` exactly like [`apply_xdelta3_file_1read3compute_with_hook`], but stages
///   the fully verified product into `relay_dir` as `<target>.<unique>.merged` instead of writing
///   beside the target — the origin disk sees zero writes while it is read.
/// - **Phase B (SD pure sequential write → same-disk atomic rename)**: after both MD5s pass,
///   copies the staged bytes back into a fresh exclusive `.sharlayan.tmp` beside
///   `target_file_path` — the origin file is never reopened — applies the pre-existing
///   permissions, `fsync`s, atomically renames over the old file, syncs the parent directory,
///   then deletes the relay staging file.
///
/// A Phase A failure removes only the relay file; a Phase B failure removes both the fresh
/// `.sharlayan.tmp` and the relay file. Either way the old target file stays untouched.
#[allow(clippy::too_many_arguments)]
pub fn apply_xdelta3_file_1read3compute_relay_with_hook<D: Read, F: FnMut(u64)>(
    old_file_path: &Path,
    delta_reader: D,
    target_file_path: &Path,
    relay_dir: &Path,
    expected_origin_md5: Option<&str>,
    expected_result_md5: Option<&str>,
    stream_buffer_bytes: usize,
    on_origin_cursor: F,
) -> Result<PatchApplyStats, String> {
    apply_1read3compute_auto_md5(
        old_file_path,
        delta_reader,
        target_file_path,
        Some(relay_dir),
        expected_origin_md5,
        expected_result_md5,
        stream_buffer_bytes,
        SLIDING_RETENTION_BYTES,
        on_origin_cursor,
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_1read3compute_auto_md5<D: Read, F: FnMut(u64)>(
    old_file_path: &Path,
    delta_reader: D,
    target_file_path: &Path,
    relay_dir: Option<&Path>,
    expected_origin_md5: Option<&str>,
    expected_result_md5: Option<&str>,
    stream_buffer_bytes: usize,
    retention_bytes: usize,
    mut on_origin_cursor: F,
) -> Result<PatchApplyStats, String> {
    let use_pipelined_md5 = fs::metadata(old_file_path)
        .map(|m| m.len() >= PIPELINED_MD5_THRESHOLD_BYTES)
        .unwrap_or(false);
    if use_pipelined_md5 {
        apply_xdelta3_file_1read3compute_impl(
            old_file_path,
            delta_reader,
            target_file_path,
            relay_dir,
            expected_origin_md5,
            expected_result_md5,
            stream_buffer_bytes,
            retention_bytes,
            &mut on_origin_cursor,
            AsyncMd5Hasher::new(),
            AsyncMd5Hasher::new(),
        )
    } else {
        apply_xdelta3_file_1read3compute_impl(
            old_file_path,
            delta_reader,
            target_file_path,
            relay_dir,
            expected_origin_md5,
            expected_result_md5,
            stream_buffer_bytes,
            retention_bytes,
            &mut on_origin_cursor,
            Md5Hasher::new(),
            Md5Hasher::new(),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_xdelta3_file_1read3compute_impl<D: Read, F: FnMut(u64), H1: StreamMd5, H2: StreamMd5>(
    old_file_path: &Path,
    delta_reader: D,
    target_file_path: &Path,
    relay_dir: Option<&Path>,
    expected_origin_md5: Option<&str>,
    expected_result_md5: Option<&str>,
    stream_buffer_bytes: usize,
    retention_bytes: usize,
    on_origin_cursor: &mut F,
    origin_hasher: H1,
    result_hasher: H2,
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
    let origin_total_bytes = old_file.metadata().map(|m| m.len()).unwrap_or(0);

    if let Some(parent) = target_file_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!("failed creating target directory {}: {e}", parent.display())
            })?;
        }
    }

    let existing_perms = fs::metadata(target_file_path).ok().map(|m| m.permissions());
    let (tmp_file, tmp_path) = match relay_dir {
        Some(relay_dir) => {
            fs::create_dir_all(relay_dir).map_err(|e| {
                format!(
                    "failed creating relay staging directory {}: {e}",
                    relay_dir.display()
                )
            })?;
            create_exclusive_temp_file_in(relay_dir, target_file_path, RELAY_MERGED_SUFFIX)?
        }
        None => create_exclusive_patch_temp_file(target_file_path)?,
    };

    let outcome = (|| -> Result<PatchApplyStats, String> {
        let mut source = SequentialHashingSource::new(
            old_file,
            old_file_path,
            buf_cap,
            retention_cap,
            on_origin_cursor,
            origin_hasher,
        );
        let mut out_writer =
            HashingTargetWriter::new(BufWriter::with_capacity(buf_cap, tmp_file), result_hasher);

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
        match relay_dir {
            Some(_) => {
                inner_file.sync_all().map_err(|e| {
                    format!("failed fsync on staged relay {}: {e}", tmp_path.display())
                })?;
                drop(inner_file);
                commit_relayed_stage(
                    &tmp_path,
                    target_file_path,
                    existing_perms,
                    buf_cap,
                    origin_total_bytes,
                    on_origin_cursor,
                )?;
            }
            None => {
                if let Some(perms) = existing_perms {
                    let _ = inner_file.set_permissions(perms);
                }
                inner_file.sync_all().map_err(|e| {
                    format!("failed fsync on staged target {}: {e}", tmp_path.display())
                })?;
                drop(inner_file);

                fs::rename(&tmp_path, target_file_path).map_err(|e| {
                    format!(
                        "failed atomic rename {} -> {}: {e}",
                        tmp_path.display(),
                        target_file_path.display()
                    )
                })?;
                sync_parent_dir(target_file_path);
            }
        }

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
        let mut writer = HashingTargetWriter::new(
            BufWriter::with_capacity(buf_cap, tmp_file),
            Md5Hasher::new(),
        );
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
    let dir = target.parent().unwrap_or_else(|| Path::new(""));
    create_exclusive_temp_file_in(dir, target, ".sharlayan.tmp")
}

/// Creates a unique per-invocation temporary file (`O_CREAT | O_EXCL`) inside `dir`, named after
/// `target` plus `suffix` (`.sharlayan.tmp` beside the target, `.merged` on a relay staging disk),
/// so concurrent writers or stale symlinks can never interleave or clobber inodes.
fn create_exclusive_temp_file_in(
    dir: &Path,
    target: &Path,
    suffix: &str,
) -> Result<(File, PathBuf), String> {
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
        name.push(format!(".{pid}.{seq}.{nanos:08x}.{attempt}{suffix}"));
        let candidate = dir.join(&name);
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

/// Suffix of internal-SSD relay staging files written by the one-way `Better` relay pipeline.
pub const RELAY_MERGED_SUFFIX: &str = ".merged";

/// Phase B of the one-way relay: streams the fully verified staged bytes from `relay_path`
/// (internal SSD) into a fresh exclusive `.sharlayan.tmp` beside `target_file_path` — a pure
/// sequential write on the target disk that never opens the origin file — then applies the
/// pre-existing permissions, `fsync`s, atomically renames over the target, syncs the parent
/// directory, and finally deletes the relay staging file.
fn commit_relayed_stage<F: FnMut(u64)>(
    relay_path: &Path,
    target_file_path: &Path,
    existing_perms: Option<fs::Permissions>,
    copy_buffer_bytes: usize,
    origin_bytes: u64,
    on_origin_cursor: &mut F,
) -> Result<(), String> {
    let mut src = File::open(relay_path).map_err(|e| {
        format!(
            "failed to open relay staging file {}: {e}",
            relay_path.display()
        )
    })?;
    advise_sequential_file(&src);
    let (mut dst_file, dst_path) = create_exclusive_patch_temp_file(target_file_path)?;

    let res = (|| -> Result<(), String> {
        let mut chunk = vec![0u8; copy_buffer_bytes.clamp(64 * 1024, 1024 * 1024)];
        let mut copied = 0u64;
        loop {
            let n = src.read(&mut chunk).map_err(|e| {
                format!(
                    "failed reading relay staging file {}: {e}",
                    relay_path.display()
                )
            })?;
            if n == 0 {
                break;
            }
            dst_file.write_all(&chunk[..n]).map_err(|e| {
                format!("failed writing relayed target {}: {e}", dst_path.display())
            })?;
            copied = copied.saturating_add(n as u64);
            on_origin_cursor(origin_bytes.saturating_add(copied));
        }
        if let Some(perms) = existing_perms {
            let _ = dst_file.set_permissions(perms);
        }
        dst_file
            .sync_all()
            .map_err(|e| format!("failed fsync on relayed target {}: {e}", dst_path.display()))?;
        drop(dst_file);
        fs::rename(&dst_path, target_file_path).map_err(|e| {
            format!(
                "failed atomic rename {} -> {}: {e}",
                dst_path.display(),
                target_file_path.display()
            )
        })?;
        sync_parent_dir(target_file_path);
        Ok(())
    })();

    if res.is_ok() {
        // Phase A verified these bytes and the target now owns them — reclaim the SSD at once.
        let _ = fs::remove_file(relay_path);
    } else {
        let _ = fs::remove_file(&dst_path);
    }
    res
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

trait StreamMd5 {
    fn update(&mut self, data: &[u8]);
    fn finalize_upper_hex(self) -> String;
}

impl StreamMd5 for Md5Hasher {
    #[inline]
    fn update(&mut self, data: &[u8]) {
        Md5Hasher::update(self, data);
    }

    #[inline]
    fn finalize_upper_hex(self) -> String {
        Md5Hasher::finalize_upper_hex(self)
    }
}

const ASYNC_MD5_CHUNK_BYTES: usize = 1024 * 1024;
const ASYNC_MD5_POOL_DEPTH: usize = 4;

/// Dedicated background-thread MD5 hasher with a bounded pool of reusable 1 MiB buffers.
/// Batches small writes (e.g., 16 KiB VCDIFF windows) into 1 MiB chunks before dispatching
/// to avoid channel contention and eliminate per-chunk heap allocation.
struct AsyncMd5Hasher {
    tx_work: Option<SyncSender<Vec<u8>>>,
    rx_pool: Receiver<Vec<u8>>,
    staging: Vec<u8>,
    join: Option<JoinHandle<String>>,
}

impl AsyncMd5Hasher {
    fn new() -> Self {
        let (tx_work, rx_work) = mpsc::sync_channel::<Vec<u8>>(ASYNC_MD5_POOL_DEPTH);
        let (tx_pool, rx_pool) = mpsc::sync_channel::<Vec<u8>>(ASYNC_MD5_POOL_DEPTH + 1);
        for _ in 0..ASYNC_MD5_POOL_DEPTH {
            let _ = tx_pool.send(Vec::with_capacity(ASYNC_MD5_CHUNK_BYTES));
        }
        let join = thread::spawn(move || {
            let mut hasher = Md5Hasher::new();
            while let Ok(mut buf) = rx_work.recv() {
                hasher.update(&buf);
                buf.clear();
                let _ = tx_pool.send(buf);
            }
            hasher.finalize_upper_hex()
        });
        Self {
            tx_work: Some(tx_work),
            rx_pool,
            staging: Vec::with_capacity(ASYNC_MD5_CHUNK_BYTES),
            join: Some(join),
        }
    }

    fn flush_staging(&mut self) {
        if self.staging.is_empty() {
            return;
        }
        let next_buf = self
            .rx_pool
            .recv()
            .unwrap_or_else(|_| Vec::with_capacity(ASYNC_MD5_CHUNK_BYTES));
        let full = std::mem::replace(&mut self.staging, next_buf);
        if let Some(ref tx) = self.tx_work {
            let _ = tx.send(full);
        }
    }
}

impl StreamMd5 for AsyncMd5Hasher {
    fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let space = ASYNC_MD5_CHUNK_BYTES.saturating_sub(self.staging.len());
            if space == 0 {
                self.flush_staging();
                continue;
            }
            let take = data.len().min(space);
            self.staging.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.staging.len() >= ASYNC_MD5_CHUNK_BYTES {
                self.flush_staging();
            }
        }
    }

    fn finalize_upper_hex(mut self) -> String {
        self.flush_staging();
        self.tx_work.take();
        self.join
            .take()
            .expect("AsyncMd5Hasher worker thread missing")
            .join()
            .expect("AsyncMd5Hasher worker panicked")
    }
}

impl Drop for AsyncMd5Hasher {
    fn drop(&mut self) {
        self.tx_work.take();
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

trait SourceWindowProvider {
    fn read_source_segment(&mut self, pos: u64, len: usize, out: &mut Vec<u8>) -> Result<(), String>;
}

struct SequentialHashingSource<'a, F, H: StreamMd5> {
    seq_file: File,
    origin_path: &'a Path,
    hasher: H,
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

impl<'a, F: FnMut(u64), H: StreamMd5> SequentialHashingSource<'a, F, H> {
    fn new(
        seq_file: File,
        origin_path: &'a Path,
        stream_buf_bytes: usize,
        retention_bytes: usize,
        on_cursor: &'a mut F,
        hasher: H,
    ) -> Self {
        Self {
            seq_file,
            origin_path,
            hasher,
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

impl<F: FnMut(u64), H: StreamMd5> SourceWindowProvider for SequentialHashingSource<'_, F, H> {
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

struct HashingTargetWriter<W: Write, H: StreamMd5> {
    inner: W,
    hasher: H,
    written: u64,
}

impl<W: Write, H: StreamMd5> HashingTargetWriter<W, H> {
    fn new(inner: W, hasher: H) -> Self {
        Self {
            inner,
            hasher,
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

impl<W: Write, H: StreamMd5> Write for HashingTargetWriter<W, H> {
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

// ============================================================================
// Speculative 64-Bit In-Place Merge ("注重速度" Mode) + O(1) Routing + Undo Journal
// ============================================================================

/// Default global shared RAM cap (`512 MiB`) across concurrent in-place hydration workers,
/// protecting 16 GB shared-memory handhelds (Steam Deck / ROG Ally).
pub const DEFAULT_INPLACE_MEMORY_CAP_BYTES: u64 = 512 * 1024 * 1024;

/// Files strictly smaller than `16 MiB` (`.exe`, `.index`, `ffxivgame.ver`) always use
/// atomic 1-Read-3-Compute + full MD5 verification even under `Faster` mode.
pub const INPLACE_MIN_ORIGIN_BYTES: u64 = 16 * 1024 * 1024;

/// Flash FTL erase-block granularity (`8 MiB`) used to estimate write-amplification ratio.
pub const INPLACE_ERASE_BLOCK_BYTES: u64 = 8 * 1024 * 1024;

/// Maximum discontiguous in-range overwrite extents before early-aborting to sequential CoW
/// (prevents MicroSD random-write FTL RMW cliffs observed on scattered cross-expansion patches).
pub const INPLACE_MAX_OVERWRITE_EXTENTS: usize = 512;

/// Maximum `8 MiB`-aligned dirty erase-block ratio (`25.00%` = `2500 bps`) on `RemovableFlash`.
pub const INPLACE_MAX_DIRTY_RATIO_BPS_FLASH: u32 = 2500;

/// Maximum `8 MiB`-aligned dirty erase-block ratio (`30.00%` = `3000 bps`) on `NvmeSsd` / `StandardSsd`.
pub const INPLACE_MAX_DIRTY_RATIO_BPS_SSD: u32 = 3000;

/// Maximum slab size (`4 MiB`) per coalesced in-memory `DirtyExtent`, preventing `Vec` doubling
/// memory spikes on large tail appends while issuing optimal multi-megabyte sequential writes.
const MAX_COALESCED_EXTENT_BYTES: usize = 4 * 1024 * 1024;

/// Source read-ahead window (`256 KiB`) for `pread64` in Phase 1 so adjacent `16 KiB` changed
/// windows hit RAM cache without over-reading untouched regions.
const INPLACE_SOURCE_PREFETCH_BYTES: usize = 256 * 1024;

const INPLACE_JOURNAL_SUFFIX: &str = ".sharlayan-journal.tmp";
const INPLACE_JOURNAL_HEADER_MAGIC: &[u8; 16] = b"SHARLAYAN_JNL_V1";
const INPLACE_JOURNAL_TRAILER_MAGIC: &[u8; 16] = b"SHARLAYAN_JNLEND";

/// Routing thresholds controlling speculative Phase 1 early-abort in `Faster` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InPlaceMergeLimits {
    pub min_origin_bytes: u64,
    pub erase_block_bytes: u64,
    pub max_overwrite_extents: usize,
    /// Basis points (`10_000 == 100.00%`).
    pub max_dirty_erase_ratio_bps: u32,
}

impl InPlaceMergeLimits {
    pub fn for_storage_kind(storage_kind: StorageKind) -> Self {
        let max_dirty_erase_ratio_bps = match storage_kind {
            StorageKind::RemovableFlash => INPLACE_MAX_DIRTY_RATIO_BPS_FLASH,
            StorageKind::NvmeSsd
            | StorageKind::StandardSsd
            | StorageKind::RotationalHdd
            | StorageKind::Unknown => INPLACE_MAX_DIRTY_RATIO_BPS_SSD,
        };
        Self {
            min_origin_bytes: INPLACE_MIN_ORIGIN_BYTES,
            erase_block_bytes: INPLACE_ERASE_BLOCK_BYTES,
            max_overwrite_extents: INPLACE_MAX_OVERWRITE_EXTENTS,
            max_dirty_erase_ratio_bps,
        }
    }
}

/// Shared lock-free atomic RAM budget enforcing a hard ceiling across all concurrent
/// in-place hydration workers (`O(min(C_ov + C_app, M_cap))`).
#[derive(Debug)]
pub struct InPlaceMemoryBudget {
    cap_bytes: u64,
    used_bytes: AtomicU64,
}

impl Default for InPlaceMemoryBudget {
    fn default() -> Self {
        Self::new(DEFAULT_INPLACE_MEMORY_CAP_BYTES)
    }
}

impl InPlaceMemoryBudget {
    pub fn new(cap_bytes: u64) -> Self {
        Self {
            cap_bytes,
            used_bytes: AtomicU64::new(0),
        }
    }

    pub fn cap_bytes(&self) -> u64 {
        self.cap_bytes
    }

    pub fn used_bytes(&self) -> u64 {
        self.used_bytes.load(Ordering::Acquire)
    }

    fn permit(&self) -> InPlaceMemoryPermit<'_> {
        InPlaceMemoryPermit {
            budget: self,
            reserved: 0,
        }
    }
}

struct InPlaceMemoryPermit<'a> {
    budget: &'a InPlaceMemoryBudget,
    reserved: u64,
}

impl InPlaceMemoryPermit<'_> {
    fn try_reserve(&mut self, add_bytes: u64) -> bool {
        if add_bytes == 0 {
            return true;
        }
        let mut cur = self.budget.used_bytes.load(Ordering::Relaxed);
        loop {
            let Some(next) = cur.checked_add(add_bytes) else {
                return false;
            };
            if next > self.budget.cap_bytes {
                return false;
            }
            match self.budget.used_bytes.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    self.reserved += add_bytes;
                    return true;
                }
                Err(actual) => cur = actual,
            }
        }
    }
}

impl Drop for InPlaceMemoryPermit<'_> {
    fn drop(&mut self) {
        if self.reserved > 0 {
            self.budget
                .used_bytes
                .fetch_sub(self.reserved, Ordering::Release);
        }
    }
}

/// Reason why speculative Phase 1 chose to early-abort and fall back to 1-Read-3-Compute CoW.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InPlaceFallbackReason {
    SmallFileBelowThreshold {
        orig_size: u64,
        min_required: u64,
    },
    UnsupportedVcdiffHeader(u8),
    WindowMissingAdler32,
    TooManyOverwriteExtents {
        extents: usize,
        max_allowed: usize,
    },
    DirtyEraseRatioExceeded {
        dirty_erase_bytes: u64,
        orig_size: u64,
        max_ratio_bps: u32,
    },
    MemoryBudgetExceeded {
        requested_bytes: u64,
        cap_bytes: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InPlaceApplyStats {
    pub orig_size: u64,
    pub target_bytes_total: u64,
    pub changed_overwrite_bytes: u64,
    pub tail_appended_bytes: u64,
    pub overwrite_extents: usize,
    pub dirty_erase_blocks: u64,
    pub windows_total: usize,
    pub windows_changed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InPlaceAttempt {
    Applied(InPlaceApplyStats),
    Fallback(InPlaceFallbackReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoMergeOutcome {
    InPlaceFast(InPlaceApplyStats),
    AtomicCow {
        stats: PatchApplyStats,
        fallback_reason: Option<InPlaceFallbackReason>,
    },
}

/// Deterministic fault-injection hooks for CI crash-recovery verification.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InPlaceFaultInjection {
    None,
    /// Simulates power loss while writing `<target>.sharlayan-journal.tmp` (before trailer & fsync).
    AbortMidJournalWrite,
    /// Simulates power loss AFTER `fsync(journal)` and halfway through overwriting/resizing `<target>`.
    AbortMidTargetOverwrite,
}

struct DirtyExtent {
    target_offset: u64,
    data: Vec<u8>,
}

/// Returns the deterministic Undo Journal path `<target>.sharlayan-journal.tmp`.
pub fn inplace_journal_path_for(target: &Path) -> PathBuf {
    let mut os = target.as_os_str().to_os_string();
    os.push(INPLACE_JOURNAL_SUFFIX);
    PathBuf::from(os)
}

/// Recursively scans `root_dir` (skipping symlinks) and rolls back any pending
/// `*.sharlayan-journal.tmp` files left behind by an interrupted in-place write.
///
/// Must ALWAYS execute BEFORE `game/.sharlayan-step-tx.json` reconciliation (Invariant ③).
/// Returns the number of target files rolled back from valid journals.
pub fn recover_all_pending_inplace_journals(root_dir: &Path) -> Result<usize, String> {
    fn walk(dir: &Path, depth: usize, recovered: &mut usize) -> Result<(), String> {
        if depth > 8 || !dir.exists() {
            return Ok(());
        }
        let entries = match fs::read_dir(dir) {
            Ok(it) => it,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                return Err(format!(
                    "failed scanning directory {} for inplace journals: {e}",
                    dir.display()
                ));
            }
        };
        for entry_res in entries {
            let entry = entry_res.map_err(|e| {
                format!(
                    "failed reading directory entry in {}: {e}",
                    dir.display()
                )
            })?;
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(format!("failed stat on {}: {e}", path.display()));
                }
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.file_type().is_dir() {
                walk(&path, depth + 1, recovered)?;
            } else if meta.file_type().is_file() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.ends_with(INPLACE_JOURNAL_SUFFIX)
                    && name.len() > INPLACE_JOURNAL_SUFFIX.len()
                    && recover_inplace_journal_file(&path)?
                {
                    *recovered += 1;
                }
            }
        }
        Ok(())
    }

    let mut count = 0usize;
    walk(root_dir, 0, &mut count)?;
    Ok(count)
}

/// Recovers a single `<target>.sharlayan-journal.tmp` if present:
/// - If incomplete / truncated / CRC-invalid (crash happened *during* journal creation before
///   `fsync(journal)` and before `<target>` was opened for write), removes the stale journal
///   and returns `Ok(false)`.
/// - If valid (trailer magic + per-record & full-journal CRC32 verified), restores all saved
///   original byte ranges onto `<target>`, sets `<target>` length back to `orig_size`, `fsync`s
///   `<target>`, removes the journal, `fsync`s parent directory, and returns `Ok(true)`.
pub fn recover_inplace_journal_file(journal_path: &Path) -> Result<bool, String> {
    if !journal_path.exists() {
        return Ok(false);
    }
    let raw_os = journal_path.as_os_str().to_string_lossy();
    let Some(target_str) = raw_os.strip_suffix(INPLACE_JOURNAL_SUFFIX) else {
        return Err(format!(
            "invalid inplace journal filename {}",
            journal_path.display()
        ));
    };
    let target_path = PathBuf::from(target_str);

    // Pass 1: Bounded-memory streaming validation of header, records, and trailer CRC32.
    let parsed_header = validate_inplace_journal_stream(journal_path)?;
    let Some((orig_size, record_count)) = parsed_header else {
        // Incomplete journal written before Phase 2 ever opened `<target>` for write: discard cleanly.
        let _ = fs::remove_file(journal_path);
        sync_parent_dir(journal_path);
        return Ok(false);
    };

    // Pass 2: Journal is 100% intact & committed; idempotently restore `<target>` to pre-patch V1!
    if !target_path.exists() {
        if orig_size == 0 {
            let f = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&target_path)
                .map_err(|e| {
                    format!(
                        "failed recreating 0-byte target {} during journal recovery: {e}",
                        target_path.display()
                    )
                })?;
            f.sync_all()
                .map_err(|e| format!("failed syncing {}: {e}", target_path.display()))?;
        } else {
            return Err(format!(
                "cannot recover valid inplace journal {}: target file {} is missing",
                journal_path.display(),
                target_path.display()
            ));
        }
    } else {
        let target_file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&target_path)
            .map_err(|e| {
                format!(
                    "failed opening target {} for inplace journal rollback: {e}",
                    target_path.display()
                )
            })?;
        let cur_len = target_file
            .metadata()
            .map_err(|e| format!("failed stat on {}: {e}", target_path.display()))?
            .len();
        if cur_len < orig_size {
            target_file.set_len(orig_size).map_err(|e| {
                format!(
                    "failed extending {} back to {} during journal rollback: {e}",
                    target_path.display(),
                    orig_size
                )
            })?;
        }

        let mut j_reader = BufReader::with_capacity(
            256 * 1024,
            File::open(journal_path).map_err(|e| {
                format!(
                    "failed reopening validated journal {}: {e}",
                    journal_path.display()
                )
            })?,
        );
        let mut hdr = [0u8; 32];
        j_reader
            .read_exact(&mut hdr)
            .map_err(|e| format!("failed reading journal header: {e}"))?;

        let mut copy_buf = vec![0u8; 256 * 1024];
        for _ in 0..record_count {
            let mut rec_hdr = [0u8; 16];
            j_reader
                .read_exact(&mut rec_hdr)
                .map_err(|e| format!("failed reading journal record header: {e}"))?;
            let offset = u64::from_le_bytes(rec_hdr[0..8].try_into().unwrap());
            let mut rem = u64::from_le_bytes(rec_hdr[8..16].try_into().unwrap());
            let mut write_pos = offset;
            while rem > 0 {
                let take = (rem.min(copy_buf.len() as u64)) as usize;
                j_reader
                    .read_exact(&mut copy_buf[..take])
                    .map_err(|e| format!("failed reading journal payload: {e}"))?;
                target_file
                    .write_all_at(&copy_buf[..take], write_pos)
                    .map_err(|e| {
                        format!(
                            "failed restoring bytes at offset {write_pos} on {}: {e}",
                            target_path.display()
                        )
                    })?;
                write_pos += take as u64;
                rem -= take as u64;
            }
            let mut crc_skip = [0u8; 4];
            j_reader
                .read_exact(&mut crc_skip)
                .map_err(|e| format!("failed reading journal record crc: {e}"))?;
        }

        target_file.set_len(orig_size).map_err(|e| {
            format!(
                "failed restoring original size {orig_size} on {}: {e}",
                target_path.display()
            )
        })?;
        target_file
            .sync_all()
            .map_err(|e| format!("failed fsync during journal rollback on {}: {e}", target_path.display()))?;
    }

    fs::remove_file(journal_path).map_err(|e| {
        format!(
            "failed removing recovered inplace journal {}: {e}",
            journal_path.display()
        )
    })?;
    sync_parent_dir(&target_path);
    Ok(true)
}

/// Validates an Undo Journal file in `O(1)` RAM (`64 KiB` streaming buffer).
/// Returns `Ok(Some((orig_size, record_count)))` iff complete and all CRCs match,
/// or `Ok(None)` if incomplete/corrupted prior to `fsync(journal)`.
fn validate_inplace_journal_stream(journal_path: &Path) -> Result<Option<(u64, u64)>, String> {
    let f = File::open(journal_path)
        .map_err(|e| format!("failed opening inplace journal {}: {e}", journal_path.display()))?;
    let file_len = f
        .metadata()
        .map_err(|e| format!("failed stat on inplace journal {}: {e}", journal_path.display()))?
        .len();
    // Minimum valid journal: 32-byte header + 20-byte trailer = 52 bytes
    if file_len < 52 {
        return Ok(None);
    }

    let mut r = BufReader::with_capacity(64 * 1024, f);
    let mut overall_crc = Crc32Hasher::new();

    let mut hdr = [0u8; 32];
    if r.read_exact(&mut hdr).is_err() {
        return Ok(None);
    }
    if &hdr[0..16] != INPLACE_JOURNAL_HEADER_MAGIC {
        return Ok(None);
    }
    overall_crc.update(&hdr);

    let orig_size = u64::from_le_bytes(hdr[16..24].try_into().unwrap());
    let record_count = u64::from_le_bytes(hdr[24..32].try_into().unwrap());
    let mut consumed: u64 = 32;
    let mut buf = vec![0u8; 64 * 1024];

    for _ in 0..record_count {
        let mut rec_hdr = [0u8; 16];
        if r.read_exact(&mut rec_hdr).is_err() {
            return Ok(None);
        }
        let offset = u64::from_le_bytes(rec_hdr[0..8].try_into().unwrap());
        let len = u64::from_le_bytes(rec_hdr[8..16].try_into().unwrap());
        let Some(rec_end) = offset.checked_add(len) else {
            return Ok(None);
        };
        if rec_end > orig_size {
            return Ok(None);
        }
        let Some(next_consumed) = consumed.checked_add(16).and_then(|v| v.checked_add(len)).and_then(|v| v.checked_add(4)) else {
            return Ok(None);
        };
        if next_consumed + 20 > file_len {
            return Ok(None);
        }

        let mut rec_crc = Crc32Hasher::new();
        rec_crc.update(&rec_hdr);
        overall_crc.update(&rec_hdr);

        let mut rem = len;
        while rem > 0 {
            let take = (rem.min(buf.len() as u64)) as usize;
            if r.read_exact(&mut buf[..take]).is_err() {
                return Ok(None);
            }
            rec_crc.update(&buf[..take]);
            overall_crc.update(&buf[..take]);
            rem -= take as u64;
        }

        let mut crc_bytes = [0u8; 4];
        if r.read_exact(&mut crc_bytes).is_err() {
            return Ok(None);
        }
        let expected_rec_crc = u32::from_le_bytes(crc_bytes);
        if rec_crc.finalize() != expected_rec_crc {
            return Ok(None);
        }
        overall_crc.update(&crc_bytes);
        consumed = next_consumed;
    }

    if consumed + 20 != file_len {
        return Ok(None);
    }

    let mut trailer = [0u8; 20];
    if r.read_exact(&mut trailer).is_err() {
        return Ok(None);
    }
    if &trailer[0..16] != INPLACE_JOURNAL_TRAILER_MAGIC {
        return Ok(None);
    }
    overall_crc.update(&trailer[0..16]);
    let expected_overall = u32::from_le_bytes(trailer[16..20].try_into().unwrap());
    if overall_crc.finalize() != expected_overall {
        return Ok(None);
    }

    Ok(Some((orig_size, record_count)))
}

/// High-level automatic hydration dispatcher for `Faster` (`注重速度`) preference:
/// 1. Attempts single-pass speculative in-place merge (`try_apply_xdelta3_inplace_with_hook`).
/// 2. If Phase 1 early-aborts due to small-file guard (`< 16 MiB`), `> 512` scattered extents,
///    `8 MiB` erase-block dirty ratio (`> 25%` MicroSD / `> 30%` SSD), or global memory quota,
///    immediately opens a fresh delta stream via `open_delta()` and completes via constant-memory
///    `apply_xdelta3_file_1read3compute_with_hook` (full `OriginMD5` + `ResultMD5` + atomic rename).
/// 3. Never falls back on actual payload corruption (`Adler32` / `DeltaMD5` / I/O error -> fail-closed `Err`).
#[allow(clippy::too_many_arguments)]
pub fn apply_xdelta3_auto_with_fallback<D, OpenFn, F>(
    target_file_path: &Path,
    mut open_delta: OpenFn,
    expected_origin_md5: Option<&str>,
    expected_result_md5: Option<&str>,
    stream_buffer_bytes: usize,
    limits: &InPlaceMergeLimits,
    budget: &InPlaceMemoryBudget,
    mut on_progress_cursor: F,
) -> Result<AutoMergeOutcome, String>
where
    D: Read,
    OpenFn: FnMut() -> Result<D, String>,
    F: FnMut(u64),
{
    // Pre-check size before opening the first delta stream when below `min_origin_bytes` (`< 16 MiB`),
    // avoiding even opening `.zip` twice for small `.exe` / `.index` files!
    let orig_meta = fs::metadata(target_file_path).map_err(|e| {
        format!(
            "failed to stat origin file {}: {e}",
            target_file_path.display()
        )
    })?;
    if orig_meta.len() < limits.min_origin_bytes {
        let delta = open_delta()?;
        let stats = apply_xdelta3_file_1read3compute_with_hook(
            target_file_path,
            delta,
            target_file_path,
            expected_origin_md5,
            expected_result_md5,
            stream_buffer_bytes,
            &mut on_progress_cursor,
        )?;
        return Ok(AutoMergeOutcome::AtomicCow {
            stats,
            fallback_reason: Some(InPlaceFallbackReason::SmallFileBelowThreshold {
                orig_size: orig_meta.len(),
                min_required: limits.min_origin_bytes,
            }),
        });
    }

    let first_delta = open_delta()?;
    match try_apply_xdelta3_inplace_with_hook(
        target_file_path,
        first_delta,
        limits,
        budget,
        &mut on_progress_cursor,
    )? {
        InPlaceAttempt::Applied(stats) => Ok(AutoMergeOutcome::InPlaceFast(stats)),
        InPlaceAttempt::Fallback(reason) => {
            let second_delta = open_delta()?;
            let stats = apply_xdelta3_file_1read3compute_with_hook(
                target_file_path,
                second_delta,
                target_file_path,
                expected_origin_md5,
                expected_result_md5,
                stream_buffer_bytes,
                &mut on_progress_cursor,
            )?;
            Ok(AutoMergeOutcome::AtomicCow {
                stats,
                fallback_reason: Some(reason),
            })
        }
    }
}

/// Attempts single-pass speculative Phase 1 decoding + Phase 2 Undo-Journaled in-place overwrite.
pub fn try_apply_xdelta3_inplace_with_hook<D: Read, F: FnMut(u64)>(
    target_file_path: &Path,
    delta_reader: D,
    limits: &InPlaceMergeLimits,
    budget: &InPlaceMemoryBudget,
    on_progress_cursor: F,
) -> Result<InPlaceAttempt, String> {
    try_apply_xdelta3_inplace_with_fault(
        target_file_path,
        delta_reader,
        limits,
        budget,
        InPlaceFaultInjection::None,
        on_progress_cursor,
    )
}

#[doc(hidden)]
pub fn try_apply_xdelta3_inplace_with_fault<D: Read, F: FnMut(u64)>(
    target_file_path: &Path,
    raw_delta: D,
    limits: &InPlaceMergeLimits,
    budget: &InPlaceMemoryBudget,
    fault: InPlaceFaultInjection,
    mut on_progress_cursor: F,
) -> Result<InPlaceAttempt, String> {
    // Heal any leftover `.sharlayan-journal.tmp` on this target before inspecting `orig_size`.
    let journal_path = inplace_journal_path_for(target_file_path);
    if journal_path.exists() {
        let _ = recover_inplace_journal_file(&journal_path)?;
    }

    let source_file = File::open(target_file_path).map_err(|e| {
        format!(
            "failed opening target file {} for in-place merge: {e}",
            target_file_path.display()
        )
    })?;
    let orig_size = source_file
        .metadata()
        .map_err(|e| format!("failed stat on {}: {e}", target_file_path.display()))?
        .len();

    if orig_size < limits.min_origin_bytes {
        return Ok(InPlaceAttempt::Fallback(
            InPlaceFallbackReason::SmallFileBelowThreshold {
                orig_size,
                min_required: limits.min_origin_bytes,
            },
        ));
    }

    let erase_blk_sz = limits.erase_block_bytes.max(4096);
    // Maximum allowed dirty erase-block bytes (`max(orig_size * ratio, 1 * erase_blk_sz)` so
    // files in `[16 MiB, 32 MiB)` touching a single 8 MiB erase block are not dead-zoned).
    let ratio_cap_bytes =
        (((orig_size as u128) * (limits.max_dirty_erase_ratio_bps as u128)) / 10_000) as u64;
    let max_dirty_erase_bytes = ratio_cap_bytes.max(erase_blk_sz).min(orig_size.max(erase_blk_sz));

    // =========================================================================
    // Phase 1: Single-Pass Speculative VCDIFF Decode & O(1) Routing
    // (Invariant ①: All changed windows decoded in memory + read handle closed BEFORE Phase 2!)
    // =========================================================================
    let mut permit = budget.permit();
    let mut delta = BufReader::with_capacity(256 * 1024, raw_delta);

    let mut magic = [0u8; 4];
    delta
        .read_exact(&mut magic)
        .map_err(|e| format!("failed reading VCDIFF header: {e}"))?;
    if magic != VCDIFF_MAGIC {
        return Err(format!("invalid VCDIFF magic: {magic:02X?}"));
    }

    let hdr_indicator = read_u8_reader(&mut delta)?
        .ok_or_else(|| "unexpected EOF in VCDIFF Hdr_Indicator".to_string())?;
    if hdr_indicator & (VCD_DECOMPRESS | VCD_CODETABLE) != 0 {
        return Ok(InPlaceAttempt::Fallback(
            InPlaceFallbackReason::UnsupportedVcdiffHeader(hdr_indicator),
        ));
    }
    if hdr_indicator & VCD_APPHEADER != 0 {
        let app_len = read_varint_u64_reader(&mut delta)?;
        skip_exact(&mut delta, app_len)?;
    }

    // 4 O(1) stack routing variables (`last_dirty_end`, `overwrite_extents`, `last_erase_blk`, `dirty_erase_blks`)
    let mut last_dirty_end: Option<u64> = None;
    let mut overwrite_extents: usize = 0;
    let mut last_erase_blk: Option<u64> = None;
    let mut dirty_erase_blks: u64 = 0;
    let mut dirty_erase_bytes: u64 = 0;

    let mut changed_overwrite_bytes: u64 = 0;
    let mut tail_appended_bytes: u64 = 0;
    let mut windows_total: usize = 0;
    let mut windows_changed: usize = 0;
    let mut target_stream_offset: u64 = 0;
    let mut last_reported_progress: u64 = 0;

    let mut dirty_extents: Vec<DirtyExtent> = Vec::new();
    let mut cache = AddrCache::new();
    let mut delta_win_buf = Vec::new();
    let mut target_win = Vec::new();
    let mut vcd_target_src_buf = Vec::new();
    let mut cached_src_pos: u64 = 0;
    let mut cached_src_buf: Vec<u8> = Vec::new();

    let mut record_overwrite_routing = |ov_start: u64, ov_end: u64| -> Option<InPlaceFallbackReason> {
        if ov_start >= ov_end {
            return None;
        }
        if last_dirty_end != Some(ov_start) {
            overwrite_extents += 1;
        }
        last_dirty_end = Some(ov_end);
        if overwrite_extents > limits.max_overwrite_extents {
            return Some(InPlaceFallbackReason::TooManyOverwriteExtents {
                extents: overwrite_extents,
                max_allowed: limits.max_overwrite_extents,
            });
        }

        let first_blk = ov_start / erase_blk_sz;
        let last_blk = (ov_end - 1) / erase_blk_sz;
        let new_first = match last_erase_blk {
            Some(prev) if first_blk <= prev => prev + 1,
            _ => first_blk,
        };
        if last_blk >= new_first {
            let added_blks = (last_blk - new_first) + 1;
            dirty_erase_blks += added_blks;
            // Exact covered bytes within `[0..orig_size)` across blocks `new_first..=last_blk`
            let range_byte_start = new_first * erase_blk_sz;
            let range_byte_end = ((last_blk + 1).saturating_mul(erase_blk_sz)).min(orig_size);
            dirty_erase_bytes =
                dirty_erase_bytes.saturating_add(range_byte_end.saturating_sub(range_byte_start));
            last_erase_blk = Some(last_blk);
        }
        if dirty_erase_bytes > max_dirty_erase_bytes {
            return Some(InPlaceFallbackReason::DirtyEraseRatioExceeded {
                dirty_erase_bytes,
                orig_size,
                max_ratio_bps: limits.max_dirty_erase_ratio_bps,
            });
        }
        None
    };

    while let Some(win_indicator) = read_u8_reader(&mut delta)? {
        let mut seg_len = 0usize;
        let mut seg_pos = 0u64;
        if win_indicator & (WIN_VCD_SOURCE | WIN_VCD_TARGET) != 0 {
            let seg_len_u64 = read_varint_u64_reader(&mut delta)?;
            seg_pos = read_varint_u64_reader(&mut delta)?;
            seg_len = usize::try_from(seg_len_u64)
                .map_err(|_| "VCDIFF segment length exceeds usize".to_string())?;
            if seg_len > 256 * 1024 * 1024 {
                return Err(format!(
                    "VCDIFF segment length {seg_len} exceeds 256 MiB safety cap"
                ));
            }
            if win_indicator & WIN_VCD_SOURCE != 0 {
                let seg_end = seg_pos
                    .checked_add(seg_len as u64)
                    .ok_or_else(|| "VCDIFF source segment end overflow".to_string())?;
                if seg_end > orig_size {
                    return Err(format!(
                        "VCDIFF source window ({seg_pos}..{seg_end}) exceeds origin file size ({orig_size})"
                    ));
                }
            } else {
                let seg_end = seg_pos
                    .checked_add(seg_len as u64)
                    .ok_or_else(|| "VCD_TARGET segment end overflow".to_string())?;
                if seg_end > target_stream_offset {
                    return Err("VCD_TARGET segment exceeds emitted target offset".to_string());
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

        let data_sec_raw = &cursor[..data_len];
        let inst_sec_raw = &cursor[data_len..data_len + inst_len];
        let addr_sec_raw = &cursor[data_len + inst_len..];

        let win_start = target_stream_offset;
        let win_end = win_start
            .checked_add(target_win_len as u64)
            .ok_or_else(|| "VCDIFF target offset overflow".to_string())?;

        // Fast O(1)-I/O check: skip unchanged identity windows without touching `source_file`!
        if target_win_len == 0
            || is_identity_source_copy_window(
                win_indicator,
                seg_pos,
                seg_len,
                win_start,
                target_win_len,
                orig_size,
                data_len,
                inst_sec_raw,
                addr_sec_raw,
            )
        {
            target_stream_offset = win_end;
            windows_total += 1;
            let phase1_prog = (target_stream_offset.min(orig_size) * 3) / 4;
            if phase1_prog.saturating_sub(last_reported_progress) >= 4 * 1024 * 1024 {
                last_reported_progress = phase1_prog;
                on_progress_cursor(phase1_prog);
            }
            continue;
        }

        // Fail-safe: every changed window MUST carry `WIN_VCD_ADLER32` to skip full-file MD5!
        let Some(exp_chk) = expected_adler else {
            return Ok(InPlaceAttempt::Fallback(
                InPlaceFallbackReason::WindowMissingAdler32,
            ));
        };

        // Tail-append exemption (`win_start >= orig_size` is exempt; in-range overwrites checked in O(1))
        if win_start < orig_size {
            let ov_end = win_end.min(orig_size);
            if let Some(reason) = record_overwrite_routing(win_start, ov_end) {
                return Ok(InPlaceAttempt::Fallback(reason));
            }
            changed_overwrite_bytes += ov_end - win_start;
            if win_end > orig_size {
                tail_appended_bytes += win_end - orig_size;
            }
        } else {
            tail_appended_bytes += target_win_len as u64;
        }

        // Enforce shared global memory budget BEFORE allocating this changed window's extent bytes
        let reserve_bytes = target_win_len as u64;
        if !permit.try_reserve(reserve_bytes) {
            return Ok(InPlaceAttempt::Fallback(
                InPlaceFallbackReason::MemoryBudgetExceeded {
                    requested_bytes: permit.reserved.saturating_add(reserve_bytes),
                    cap_bytes: budget.cap_bytes(),
                },
            ));
        }

        // Load source slice (with cached `pread64` prefetch for `WIN_VCD_SOURCE` so adjacent
        // 16 KiB windows sharing an `xdelta3` source block incur zero redundant disk reads!)
        let src_slice: &[u8] = if win_indicator & WIN_VCD_SOURCE != 0 && seg_len > 0 {
            let req_end = seg_pos + (seg_len as u64);
            let cache_end = cached_src_pos + (cached_src_buf.len() as u64);
            if seg_pos < cached_src_pos || req_end > cache_end {
                let fetch_len_u64 = (seg_len.max(INPLACE_SOURCE_PREFETCH_BYTES) as u64)
                    .min(orig_size - seg_pos);
                let fetch_len = fetch_len_u64 as usize;
                cached_src_buf.resize(fetch_len, 0);
                source_file
                    .read_exact_at(&mut cached_src_buf, seg_pos)
                    .map_err(|e| {
                        format!(
                            "failed pread64 on {} at {seg_pos}..{}: {e}",
                            target_file_path.display(),
                            seg_pos + fetch_len_u64
                        )
                    })?;
                cached_src_pos = seg_pos;
            }
            let rel = (seg_pos - cached_src_pos) as usize;
            &cached_src_buf[rel..rel + seg_len]
        } else if win_indicator & WIN_VCD_TARGET != 0 && seg_len > 0 {
            reconstruct_vcd_target_segment(
                &source_file,
                orig_size,
                &dirty_extents,
                seg_pos,
                seg_len,
                &mut vcd_target_src_buf,
            )?;
            &vcd_target_src_buf
        } else {
            &[]
        };

        let mut data_sec = data_sec_raw;
        let mut inst_sec = inst_sec_raw;
        let mut addr_sec = addr_sec_raw;
        cache.reset();
        target_win.clear();
        target_win.reserve(target_win_len.min(64 * 1024));

        while !inst_sec.is_empty() {
            let opcode = read_u8_slice(&mut inst_sec)?;
            let (op1, op2) = DEFAULT_CODE_TABLE[opcode as usize];
            execute_vcd_op(
                op1,
                target_win_len,
                src_slice,
                &mut target_win,
                &mut data_sec,
                &mut inst_sec,
                &mut addr_sec,
                &mut cache,
            )?;
            execute_vcd_op(
                op2,
                target_win_len,
                src_slice,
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

        let actual_chk = adler2::adler32_slice(&target_win);
        if actual_chk != exp_chk {
            return Err(format!(
                "xdelta3 window Adler32 mismatch: expected 0x{exp_chk:08x}, got 0x{actual_chk:08x}"
            ));
        }

        append_coalesced_dirty_window(&mut dirty_extents, win_start, &target_win);

        target_stream_offset = win_end;
        windows_total += 1;
        windows_changed += 1;
        let phase1_prog = (target_stream_offset.min(orig_size) * 3) / 4;
        if phase1_prog.saturating_sub(last_reported_progress) >= 2 * 1024 * 1024 {
            last_reported_progress = phase1_prog;
            on_progress_cursor(phase1_prog);
        }
    }

    let final_target_size = target_stream_offset;

    // If the patched file shrinks (`final_target_size < orig_size`), the truncated tail
    // `[final_target_size .. orig_size)` ALSO mutates the original file and MUST pass routing
    // thresholds so Phase 2 can back it up losslessly in the Undo Journal!
    if final_target_size < orig_size {
        if let Some(reason) = record_overwrite_routing(final_target_size, orig_size) {
            return Ok(InPlaceAttempt::Fallback(reason));
        }
        changed_overwrite_bytes += orig_size - final_target_size;
    }

    // Drop Phase 1 read handle and transient scratch buffers BEFORE Phase 2 (Invariant ①)!
    drop(delta);
    drop(cached_src_buf);
    drop(vcd_target_src_buf);
    drop(target_win);
    drop(delta_win_buf);
    drop(source_file);

    // Fast no-op exit if 0 bytes changed and file length did not change
    if dirty_extents.is_empty() && final_target_size == orig_size {
        on_progress_cursor(orig_size);
        return Ok(InPlaceAttempt::Applied(InPlaceApplyStats {
            orig_size,
            target_bytes_total: final_target_size,
            changed_overwrite_bytes: 0,
            tail_appended_bytes: 0,
            overwrite_extents: 0,
            dirty_erase_blocks: 0,
            windows_total,
            windows_changed: 0,
        }));
    }

    // =========================================================================
    // Phase 2: Undo Journal Commit (`fsync`) -> In-Place Write (`fsync`) -> Cleanup
    // (Invariant ②: Journal + parent dir MUST `fsync` before opening target for write!)
    // =========================================================================
    let journal_ranges = build_undo_journal_ranges(&dirty_extents, orig_size, final_target_size);
    write_and_sync_inplace_journal(
        target_file_path,
        &journal_path,
        orig_size,
        &journal_ranges,
        fault,
    )?;

    write_dirty_extents_and_finalize_target(
        target_file_path,
        &dirty_extents,
        orig_size,
        final_target_size,
        fault,
        &mut on_progress_cursor,
    )?;

    fs::remove_file(&journal_path).map_err(|e| {
        format!(
            "failed removing completed inplace journal {}: {e}",
            journal_path.display()
        )
    })?;
    sync_parent_dir(target_file_path);
    on_progress_cursor(orig_size);

    Ok(InPlaceAttempt::Applied(InPlaceApplyStats {
        orig_size,
        target_bytes_total: final_target_size,
        changed_overwrite_bytes,
        tail_appended_bytes,
        overwrite_extents,
        dirty_erase_blocks: dirty_erase_blks,
        windows_total,
        windows_changed,
    }))
}

#[allow(clippy::too_many_arguments)]
fn is_identity_source_copy_window(
    win_indicator: u8,
    seg_pos: u64,
    seg_len: usize,
    win_start: u64,
    target_win_len: usize,
    orig_size: u64,
    data_len: usize,
    mut inst_sec: &[u8],
    mut addr_sec: &[u8],
) -> bool {
    if (win_indicator & WIN_VCD_SOURCE) == 0 || (win_indicator & WIN_VCD_TARGET) != 0 {
        return false;
    }
    if data_len != 0 {
        return false;
    }
    let Some(win_end) = win_start.checked_add(target_win_len as u64) else {
        return false;
    };
    if win_end > orig_size {
        return false;
    }

    let mut cache = AddrCache::new();
    let mut emitted = 0usize;

    let mut check_op = |op: VcdOp,
                        inst_s: &mut &[u8],
                        addr_s: &mut &[u8],
                        emitted_ref: &mut usize|
     -> Result<bool, String> {
        match op {
            VcdOp::Noop => Ok(true),
            VcdOp::Add { .. } | VcdOp::Run => Ok(false),
            VcdOp::Copy { size, mode } => {
                let len = if size == 0 {
                    read_varint_usize_slice(inst_s)?
                } else {
                    size as usize
                };
                if len > target_win_len.saturating_sub(*emitted_ref) {
                    return Ok(false);
                }
                let here = seg_len + *emitted_ref;
                let addr = cache.decode(addr_s, here, mode)?;
                // Must copy strictly from `WIN_VCD_SOURCE` (`addr + len <= seg_len`) at the
                // exact identity file offset (`seg_pos + addr == win_start + *emitted_ref`).
                let Some(src_end) = addr.checked_add(len) else {
                    return Ok(false);
                };
                if src_end > seg_len {
                    return Ok(false);
                }
                if seg_pos.checked_add(addr as u64) != win_start.checked_add(*emitted_ref as u64) {
                    return Ok(false);
                }
                *emitted_ref += len;
                Ok(true)
            }
        }
    };

    while !inst_sec.is_empty() {
        let Ok(opcode) = read_u8_slice(&mut inst_sec) else {
            return false;
        };
        let (op1, op2) = DEFAULT_CODE_TABLE[opcode as usize];
        match check_op(op1, &mut inst_sec, &mut addr_sec, &mut emitted) {
            Ok(true) => {}
            _ => return false,
        }
        match check_op(op2, &mut inst_sec, &mut addr_sec, &mut emitted) {
            Ok(true) => {}
            _ => return false,
        }
    }

    addr_sec.is_empty() && emitted == target_win_len
}

fn reconstruct_vcd_target_segment(
    source_file: &File,
    orig_size: u64,
    dirty_extents: &[DirtyExtent],
    seg_pos: u64,
    seg_len: usize,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    out.resize(seg_len, 0);
    let orig_avail = orig_size
        .saturating_sub(seg_pos)
        .min(seg_len as u64) as usize;
    if orig_avail > 0 {
        source_file
            .read_exact_at(&mut out[..orig_avail], seg_pos)
            .map_err(|e| format!("failed pread64 for VCD_TARGET base segment: {e}"))?;
    }

    let seg_end = seg_pos + (seg_len as u64);
    let start_idx = dirty_extents
        .partition_point(|ext| ext.target_offset + (ext.data.len() as u64) <= seg_pos);
    for ext in &dirty_extents[start_idx..] {
        if ext.target_offset >= seg_end {
            break;
        }
        let ext_end = ext.target_offset + (ext.data.len() as u64);
        let ov_start = seg_pos.max(ext.target_offset);
        let ov_end = seg_end.min(ext_end);
        if ov_start < ov_end {
            let dst_off = (ov_start - seg_pos) as usize;
            let src_off = (ov_start - ext.target_offset) as usize;
            let copy_len = (ov_end - ov_start) as usize;
            out[dst_off..dst_off + copy_len]
                .copy_from_slice(&ext.data[src_off..src_off + copy_len]);
        }
    }
    Ok(())
}

fn append_coalesced_dirty_window(
    dirty_extents: &mut Vec<DirtyExtent>,
    mut win_start: u64,
    mut data: &[u8],
) {
    while !data.is_empty() {
        if let Some(last) = dirty_extents.last_mut() {
            let last_end = last.target_offset + (last.data.len() as u64);
            if last_end == win_start && last.data.len() < MAX_COALESCED_EXTENT_BYTES {
                let space = MAX_COALESCED_EXTENT_BYTES - last.data.len();
                let take = data.len().min(space);
                last.data.extend_from_slice(&data[..take]);
                win_start += take as u64;
                data = &data[take..];
                continue;
            }
        }
        let take = data.len().min(MAX_COALESCED_EXTENT_BYTES);
        dirty_extents.push(DirtyExtent {
            target_offset: win_start,
            data: data[..take].to_vec(),
        });
        win_start += take as u64;
        data = &data[take..];
    }
}

fn build_undo_journal_ranges(
    dirty_extents: &[DirtyExtent],
    orig_size: u64,
    final_target_size: u64,
) -> Vec<(u64, u64)> {
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    let mut push_range = |start: u64, end: u64| {
        if start >= end {
            return;
        }
        let len = end - start;
        if let Some((last_off, last_len)) = ranges.last_mut() {
            if *last_off + *last_len == start {
                *last_len += len;
                return;
            }
            if start < *last_off + *last_len {
                let merged_end = (*last_off + *last_len).max(end);
                *last_len = merged_end - *last_off;
                return;
            }
        }
        ranges.push((start, len));
    };

    for ext in dirty_extents {
        if ext.target_offset < orig_size {
            let ov_end = (ext.target_offset + (ext.data.len() as u64)).min(orig_size);
            push_range(ext.target_offset, ov_end);
        }
    }
    if final_target_size < orig_size {
        push_range(final_target_size, orig_size);
    }
    ranges
}

fn write_and_sync_inplace_journal(
    target_path: &Path,
    journal_path: &Path,
    orig_size: u64,
    ranges: &[(u64, u64)],
    fault: InPlaceFaultInjection,
) -> Result<(), String> {
    let orig_reader = File::open(target_path).map_err(|e| {
        format!(
            "failed opening {} read-only to build Undo Journal: {e}",
            target_path.display()
        )
    })?;
    let j_file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(journal_path)
        .map_err(|e| {
            format!(
                "failed creating Undo Journal {}: {e}",
                journal_path.display()
            )
        })?;
    let mut writer = BufWriter::with_capacity(256 * 1024, j_file);
    let mut overall_crc = Crc32Hasher::new();

    let mut hdr = [0u8; 32];
    hdr[0..16].copy_from_slice(INPLACE_JOURNAL_HEADER_MAGIC);
    hdr[16..24].copy_from_slice(&orig_size.to_le_bytes());
    hdr[24..32].copy_from_slice(&(ranges.len() as u64).to_le_bytes());
    writer
        .write_all(&hdr)
        .map_err(|e| format!("failed writing Undo Journal header: {e}"))?;
    overall_crc.update(&hdr);

    if fault == InPlaceFaultInjection::AbortMidJournalWrite {
        let _ = writer.flush();
        return Err("simulated fault: AbortMidJournalWrite before trailer & fsync".to_string());
    }

    let mut copy_buf = vec![0u8; 256 * 1024];
    for &(offset, len) in ranges {
        let mut rec_hdr = [0u8; 16];
        rec_hdr[0..8].copy_from_slice(&offset.to_le_bytes());
        rec_hdr[8..16].copy_from_slice(&len.to_le_bytes());
        writer
            .write_all(&rec_hdr)
            .map_err(|e| format!("failed writing Undo Journal record header: {e}"))?;

        let mut rec_crc = Crc32Hasher::new();
        rec_crc.update(&rec_hdr);
        overall_crc.update(&rec_hdr);

        let mut rem = len;
        let mut read_pos = offset;
        while rem > 0 {
            let take = (rem.min(copy_buf.len() as u64)) as usize;
            orig_reader
                .read_exact_at(&mut copy_buf[..take], read_pos)
                .map_err(|e| {
                    format!(
                        "failed reading original bytes at {read_pos} from {} for Undo Journal: {e}",
                        target_path.display()
                    )
                })?;
            writer
                .write_all(&copy_buf[..take])
                .map_err(|e| format!("failed writing Undo Journal payload: {e}"))?;
            rec_crc.update(&copy_buf[..take]);
            overall_crc.update(&copy_buf[..take]);
            read_pos += take as u64;
            rem -= take as u64;
        }

        let crc_bytes = rec_crc.finalize().to_le_bytes();
        writer
            .write_all(&crc_bytes)
            .map_err(|e| format!("failed writing Undo Journal record crc: {e}"))?;
        overall_crc.update(&crc_bytes);
    }

    overall_crc.update(INPLACE_JOURNAL_TRAILER_MAGIC);
    let final_crc = overall_crc.finalize();
    let mut trailer = [0u8; 20];
    trailer[0..16].copy_from_slice(INPLACE_JOURNAL_TRAILER_MAGIC);
    trailer[16..20].copy_from_slice(&final_crc.to_le_bytes());
    writer
        .write_all(&trailer)
        .map_err(|e| format!("failed writing Undo Journal trailer: {e}"))?;

    let inner = writer
        .into_inner()
        .map_err(|e| format!("failed flushing Undo Journal {}: {e}", journal_path.display()))?;
    inner
        .sync_all()
        .map_err(|e| format!("failed fsync on Undo Journal {}: {e}", journal_path.display()))?;
    drop(inner);
    drop(orig_reader);
    sync_parent_dir(journal_path);
    Ok(())
}

fn write_dirty_extents_and_finalize_target<F: FnMut(u64)>(
    target_path: &Path,
    dirty_extents: &[DirtyExtent],
    orig_size: u64,
    final_target_size: u64,
    fault: InPlaceFaultInjection,
    on_progress_cursor: &mut F,
) -> Result<(), String> {
    let target_file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(target_path)
        .map_err(|e| {
            format!(
                "failed opening {} read-write for Phase 2 in-place apply: {e}",
                target_path.display()
            )
        })?;

    let total_dirty: u64 = dirty_extents.iter().map(|e| e.data.len() as u64).sum();
    let mut written_dirty: u64 = 0;
    let base_prog = (orig_size * 3) / 4;
    let rem_prog = orig_size.saturating_sub(base_prog);
    let abort_after_extents = (dirty_extents.len() / 2).max(1);

    for (idx, ext) in dirty_extents.iter().enumerate() {
        target_file
            .write_all_at(&ext.data, ext.target_offset)
            .map_err(|e| {
                format!(
                    "failed in-place pwrite64 at offset {} on {}: {e}",
                    ext.target_offset,
                    target_path.display()
                )
            })?;
        written_dirty += ext.data.len() as u64;
        if total_dirty > 0 {
            let add = ((rem_prog as u128) * (written_dirty as u128) / (total_dirty as u128)) as u64;
            on_progress_cursor(base_prog.saturating_add(add).min(orig_size));
        }

        if fault == InPlaceFaultInjection::AbortMidTargetOverwrite
            && idx + 1 >= abort_after_extents
            && final_target_size >= orig_size
        {
            let _ = target_file.sync_data();
            return Err(
                "simulated fault: AbortMidTargetOverwrite leaving valid Undo Journal on disk"
                    .to_string(),
            );
        }
    }

    target_file.set_len(final_target_size).map_err(|e| {
        format!(
            "failed resizing {} to {final_target_size} in Phase 2: {e}",
            target_path.display()
        )
    })?;

    if fault == InPlaceFaultInjection::AbortMidTargetOverwrite && final_target_size < orig_size {
        let _ = target_file.sync_data();
        return Err(
            "simulated fault: AbortMidTargetOverwrite after set_len shrink before journal cleanup"
                .to_string(),
        );
    }

    target_file
        .sync_all()
        .map_err(|e| format!("failed fsync on target {}: {e}", target_path.display()))?;
    Ok(())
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

    #[test]
    fn async_md5_hasher_matches_serial_across_chunk_and_pool_boundaries() {
        // 1. Empty stream
        assert_eq!(
            AsyncMd5Hasher::new().finalize_upper_hex(),
            Md5Hasher::digest_upper_hex(&[])
        );

        // 2. Multi-MiB stream (> ASYNC_MD5_POOL_DEPTH * ASYNC_MD5_CHUNK_BYTES = 4 MiB) fed in
        //    irregular slice sizes crossing 1 MiB chunk boundaries to exercise pool wrap-around.
        let total = 5 * 1024 * 1024 + 137;
        let mut payload = vec![0u8; total];
        let mut seed = 0xA5A5_5A5A_1234_5678u64;
        for chunk in payload.chunks_mut(8) {
            seed ^= seed >> 12;
            seed ^= seed << 25;
            seed ^= seed >> 27;
            let bytes = seed.wrapping_mul(0x2545F4914F6CDD1D).to_le_bytes();
            let n = chunk.len();
            chunk.copy_from_slice(&bytes[..n]);
        }

        let mut async_h = AsyncMd5Hasher::new();
        let mut pos = 0usize;
        let steps = [1usize, 17, 16 * 1024, 300 * 1024, 1_500_000, 777_777];
        let mut step_idx = 0usize;
        while pos < payload.len() {
            let take = steps[step_idx % steps.len()].min(payload.len() - pos);
            async_h.update(&payload[pos..pos + take]);
            pos += take;
            step_idx += 1;
        }

        assert_eq!(
            async_h.finalize_upper_hex(),
            Md5Hasher::digest_upper_hex(&payload)
        );
    }

    #[test]
    fn pipelined_1read3compute_matches_serial_and_rolls_back_on_mismatch() {
        let dir = std::env::temp_dir().join(format!(
            "sharlayan-pipelined-md5-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Build a 3 MiB origin file (24 x 128 KiB windows) so both OriginMD5 and ResultMD5
        // span multiple 1 MiB async chunks.
        let win_size = 128 * 1024usize;
        let num_wins = 24usize;
        let mut origin = vec![0u8; win_size * num_wins];
        for (i, b) in origin.iter_mut().enumerate() {
            *b = ((i.wrapping_mul(31) ^ (i >> 8)) & 0xFF) as u8;
        }
        let origin_md5 = Md5Hasher::digest_upper_hex(&origin);

        // Encode a multi-window VCDIFF delta (alternating unchanged COPY and modified COPY+ADD)
        let mut delta = vec![0xD6, 0xC3, 0xC4, 0x00, 0x00];
        let mut expected_target = Vec::with_capacity(origin.len());

        fn push_vcd_varint(out: &mut Vec<u8>, mut v: u64) {
            let mut tmp = [0u8; 10];
            let mut n = 0usize;
            tmp[n] = (v & 0x7F) as u8;
            n += 1;
            v >>= 7;
            while v > 0 {
                tmp[n] = ((v & 0x7F) as u8) | 0x80;
                n += 1;
                v >>= 7;
            }
            for i in (0..n).rev() {
                out.push(tmp[i]);
            }
        }

        for w in 0..num_wins {
            let src_slice = &origin[w * win_size..(w + 1) * win_size];
            let mut data_sec = Vec::new();
            let mut inst_sec = Vec::new();
            let mut addr_sec = Vec::new();
            let mut target_win = Vec::with_capacity(win_size);

            if w % 3 == 0 {
                let half = win_size / 2;
                inst_sec.push(19u8); // COPY size=varint, mode=0 (VCD_SELF)
                push_vcd_varint(&mut inst_sec, half as u64);
                push_vcd_varint(&mut addr_sec, 0);
                inst_sec.push(1u8); // ADD size=varint
                push_vcd_varint(&mut inst_sec, half as u64);
                let patched_tail: Vec<u8> = (0..half).map(|i| ((i ^ w) & 0xFF) as u8).collect();
                data_sec.extend_from_slice(&patched_tail);
                target_win.extend_from_slice(&src_slice[..half]);
                target_win.extend_from_slice(&patched_tail);
            } else {
                inst_sec.push(19u8); // Unchanged full-window COPY
                push_vcd_varint(&mut inst_sec, win_size as u64);
                push_vcd_varint(&mut addr_sec, 0);
                target_win.extend_from_slice(src_slice);
            }

            let adler = adler2::adler32_slice(&target_win);
            expected_target.extend_from_slice(&target_win);

            let mut body = Vec::new();
            push_vcd_varint(&mut body, win_size as u64);
            body.push(0x00);
            push_vcd_varint(&mut body, data_sec.len() as u64);
            push_vcd_varint(&mut body, inst_sec.len() as u64);
            push_vcd_varint(&mut body, addr_sec.len() as u64);
            body.extend_from_slice(&adler.to_be_bytes());
            body.extend_from_slice(&data_sec);
            body.extend_from_slice(&inst_sec);
            body.extend_from_slice(&addr_sec);

            delta.push(WIN_VCD_SOURCE | WIN_VCD_ADLER32);
            push_vcd_varint(&mut delta, win_size as u64);
            push_vcd_varint(&mut delta, (w * win_size) as u64);
            push_vcd_varint(&mut delta, body.len() as u64);
            delta.extend_from_slice(&body);
        }
        let result_md5 = Md5Hasher::digest_upper_hex(&expected_target);

        let serial_path = dir.join("serial.dat");
        let pipe_path = dir.join("pipelined.dat");
        fs::write(&serial_path, &origin).unwrap();
        fs::write(&pipe_path, &origin).unwrap();

        let serial_stats = apply_xdelta3_file_1read3compute(
            &serial_path,
            io::Cursor::new(&delta),
            &serial_path,
            Some(&origin_md5),
            Some(&result_md5),
            256 * 1024,
        )
        .expect("serial apply failed");

        let pipe_stats = apply_xdelta3_file_1read3compute_pipelined(
            &pipe_path,
            io::Cursor::new(&delta),
            &pipe_path,
            Some(&origin_md5),
            Some(&result_md5),
            256 * 1024,
        )
        .expect("pipelined apply failed");

        assert_eq!(pipe_stats, serial_stats);
        assert_eq!(fs::read(&pipe_path).unwrap(), expected_target);

        // Verify fail-closed rollback & clean temp cleanup on ResultMD5 mismatch
        let fail_path = dir.join("fail.dat");
        fs::write(&fail_path, &origin).unwrap();
        let err = apply_xdelta3_file_1read3compute_pipelined(
            &fail_path,
            io::Cursor::new(&delta),
            &fail_path,
            Some(&origin_md5),
            Some("00000000000000000000000000000000"),
            256 * 1024,
        )
        .expect_err("wrong ResultMD5 must fail closed");
        assert!(err.contains("Result MD5 mismatch"), "unexpected err: {err}");
        assert_eq!(fs::read(&fail_path).unwrap(), origin);

        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leaked temp files: {leftovers:?}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// Helper: builds a multi-window `16 KiB` VCDIFF stream (with `WIN_VCD_ADLER32`) transforming
    /// `origin` into `target` using pure identity `COPY` windows wherever 16 KiB blocks match
    /// and literal `ADD` windows where modified or tail-appended.
    fn build_16k_window_vcdiff(origin: &[u8], target: &[u8], include_adler: bool) -> Vec<u8> {
        const WIN: usize = 16 * 1024;
        let mut out = Vec::from(VCDIFF_MAGIC);
        out.push(0x00); // Hdr_Indicator = 0

        let mut off = 0usize;
        while off < target.len() {
            let win_len = (target.len() - off).min(WIN);
            let tgt_slice = &target[off..off + win_len];
            let is_identity = off + win_len <= origin.len() && &origin[off..off + win_len] == tgt_slice;

            let mut data_sec = Vec::new();
            let mut inst_sec = Vec::new();
            let mut addr_sec = Vec::new();
            let win_kind = if is_identity {
                inst_sec.push(19); // COPY(size=0, mode=0 VCD_SELF)
                push_vcd_varint(&mut inst_sec, win_len as u64);
                push_vcd_varint(&mut addr_sec, 0);
                WIN_VCD_SOURCE
            } else {
                inst_sec.push(1); // ADD(size=0)
                push_vcd_varint(&mut inst_sec, win_len as u64);
                data_sec.extend_from_slice(tgt_slice);
                0
            };

            let mut delta_enc = Vec::new();
            push_vcd_varint(&mut delta_enc, win_len as u64);
            delta_enc.push(0x00);
            push_vcd_varint(&mut delta_enc, data_sec.len() as u64);
            push_vcd_varint(&mut delta_enc, inst_sec.len() as u64);
            push_vcd_varint(&mut delta_enc, addr_sec.len() as u64);
            if include_adler {
                let adler = adler2::adler32_slice(tgt_slice);
                delta_enc.extend_from_slice(&adler.to_be_bytes());
            }
            delta_enc.extend_from_slice(&data_sec);
            delta_enc.extend_from_slice(&inst_sec);
            delta_enc.extend_from_slice(&addr_sec);

            let mut win_ind = win_kind;
            if include_adler {
                win_ind |= WIN_VCD_ADLER32;
            }
            out.push(win_ind);
            if win_kind != 0 {
                push_vcd_varint(&mut out, win_len as u64);
                push_vcd_varint(&mut out, off as u64);
            }
            push_vcd_varint(&mut out, delta_enc.len() as u64);
            out.extend_from_slice(&delta_enc);

            off += win_len;
        }
        out
    }

    #[test]
    fn inplace_small_file_guard_forces_atomic_cow_below_threshold() {
        let dir = std::env::temp_dir().join(format!(
            "sharlayan-inplace-small-guard-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let origin = deterministic_bytes(0x511A_1101, 256 * 1024); // 256 KiB < 16 MiB default
        let mut target = origin.clone();
        target[0..1024].copy_from_slice(&deterministic_bytes(0x511A_1102, 1024));
        let delta = build_16k_window_vcdiff(&origin, &target, true);

        let orig_md5 = Md5Hasher::digest_upper_hex(&origin);
        let res_md5 = Md5Hasher::digest_upper_hex(&target);

        let work = dir.join("ffxiv_dx11.exe");
        fs::write(&work, &origin).unwrap();

        let limits = InPlaceMergeLimits::for_storage_kind(StorageKind::RemovableFlash);
        let budget = InPlaceMemoryBudget::default();

        // 1. Direct `try_apply_xdelta3_inplace_with_hook` must decline with `SmallFileBelowThreshold`
        let direct = try_apply_xdelta3_inplace_with_hook(
            &work,
            io::Cursor::new(&delta),
            &limits,
            &budget,
            |_| {},
        )
        .unwrap();
        assert!(matches!(
            direct,
            InPlaceAttempt::Fallback(InPlaceFallbackReason::SmallFileBelowThreshold { .. })
        ));
        assert!(!inplace_journal_path_for(&work).exists());
        assert_eq!(fs::read(&work).unwrap(), origin);

        // 2. `apply_xdelta3_auto_with_fallback` opens delta only ONCE (pre-stat shortcut) and commits via AtomicCow
        let mut open_calls = 0usize;
        let auto_res = apply_xdelta3_auto_with_fallback(
            &work,
            || {
                open_calls += 1;
                Ok(io::Cursor::new(&delta))
            },
            Some(&orig_md5),
            Some(&res_md5),
            64 * 1024,
            &limits,
            &budget,
            |_| {},
        )
        .unwrap();
        assert_eq!(open_calls, 1, "small-file precheck should open delta stream only once");
        assert!(matches!(
            auto_res,
            AutoMergeOutcome::AtomicCow {
                fallback_reason: Some(InPlaceFallbackReason::SmallFileBelowThreshold { .. }),
                ..
            }
        ));
        assert_eq!(fs::read(&work).unwrap(), target);
        assert_eq!(budget.used_bytes(), 0);

        // 3. Missing `WIN_VCD_ADLER32` on a >= threshold file ALSO safely falls back to AtomicCow!
        let no_adler_delta = build_16k_window_vcdiff(&origin, &target, false);
        fs::write(&work, &origin).unwrap();
        let low_limits = InPlaceMergeLimits {
            min_origin_bytes: 64 * 1024,
            ..limits
        };
        let auto_no_adler = apply_xdelta3_auto_with_fallback(
            &work,
            || Ok(io::Cursor::new(&no_adler_delta)),
            Some(&orig_md5),
            Some(&res_md5),
            64 * 1024,
            &low_limits,
            &budget,
            |_| {},
        )
        .unwrap();
        assert!(matches!(
            auto_no_adler,
            AutoMergeOutcome::AtomicCow {
                fallback_reason: Some(InPlaceFallbackReason::WindowMissingAdler32),
                ..
            }
        ));
        assert_eq!(fs::read(&work).unwrap(), target);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inplace_speculative_phase1_coalesces_16k_extents_and_exempts_tail_append() {
        use std::os::unix::fs::MetadataExt;

        let dir = std::env::temp_dir().join(format!(
            "sharlayan-inplace-coalesce-tail-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 1 MiB origin (64 x 16 KiB windows) with 128 KiB test erase blocks (8 blocks total).
        // Modify 4 contiguous 16 KiB windows at offset 0..64 KiB (1 erase block = 12.5% <= 25%),
        // keep 64 KiB..1 MiB untouched, and append +512 KiB at tail (50% of orig_size!).
        // Without tail-append exemption, +512 KiB would exceed 25%/30% ratio; WITH exemption, it succeeds in-place!
        let orig_size = 1024 * 1024usize;
        let origin = deterministic_bytes(0xC0A1_E5CE, orig_size);
        let mut target = origin.clone();
        target[0..64 * 1024].copy_from_slice(&deterministic_bytes(0xBEEF_0001, 64 * 1024));
        target.extend_from_slice(&deterministic_bytes(0xBEEF_0002, 512 * 1024));

        let delta = build_16k_window_vcdiff(&origin, &target, true);
        let work = dir.join("060000.win32.dat0");
        fs::write(&work, &origin).unwrap();
        let ino_before = fs::metadata(&work).unwrap().ino();

        let limits = InPlaceMergeLimits {
            min_origin_bytes: 256 * 1024,
            erase_block_bytes: 128 * 1024,
            max_overwrite_extents: 512,
            max_dirty_erase_ratio_bps: INPLACE_MAX_DIRTY_RATIO_BPS_FLASH, // 25%
        };
        let budget = InPlaceMemoryBudget::new(8 * 1024 * 1024);

        let attempt = try_apply_xdelta3_inplace_with_hook(
            &work,
            io::Cursor::new(&delta),
            &limits,
            &budget,
            |_| {},
        )
        .expect("in-place merge with contiguous head + large tail append must succeed");

        let InPlaceAttempt::Applied(stats) = attempt else {
            panic!("expected InPlaceAttempt::Applied, got {attempt:?}");
        };
        assert_eq!(stats.orig_size, orig_size as u64);
        assert_eq!(stats.target_bytes_total, target.len() as u64);
        assert_eq!(stats.changed_overwrite_bytes, 64 * 1024);
        assert_eq!(stats.tail_appended_bytes, 512 * 1024);
        assert_eq!(
            stats.overwrite_extents, 1,
            "4 adjacent 16 KiB overwrite windows must coalesce into 1 extent"
        );
        assert_eq!(
            stats.dirty_erase_blocks, 1,
            "tail append must be exempt from dirty erase-block accounting"
        );
        assert_eq!(stats.windows_total, 96);
        assert_eq!(stats.windows_changed, 4 + 32);

        // In-place update preserves the original inode and leaves zero journal/tmp artifacts!
        let ino_after = fs::metadata(&work).unwrap().ino();
        assert_eq!(ino_before, ino_after, "in-place merge must preserve target inode");
        assert!(!inplace_journal_path_for(&work).exists());
        assert_eq!(sha256_hex(&fs::read(&work).unwrap()), sha256_hex(&target));
        assert_eq!(budget.used_bytes(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inplace_early_aborts_on_scattered_extents_and_erase_block_ratio_cliffs() {
        let dir = std::env::temp_dir().join(format!(
            "sharlayan-inplace-cliffs-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // --------------------------------------------------------------------
        // Case 1: `overwrite_extents > 512` RMW cliff early abort!
        // Build an 18 MiB file (1,152 x 16 KiB windows) where every even window 0, 2, 4, ..., 1026
        // (`514` discontiguous 16 KiB extents, all packed in the first 16.06 MiB) is modified,
        // and verify early-abort triggers at extent #513 before Phase 2 ever touches disk!
        // --------------------------------------------------------------------
        let win = 16 * 1024usize;
        let origin_ext = deterministic_bytes(0xEC7E_4701, 1160 * win);
        let mut target_ext = origin_ext.clone();
        for ext_idx in 0..514usize {
            let w_off = (ext_idx * 2) * win;
            target_ext[w_off] ^= 0xFF;
        }
        let delta_ext = build_16k_window_vcdiff(&origin_ext, &target_ext, true);
        let orig_ext_md5 = Md5Hasher::digest_upper_hex(&origin_ext);
        let res_ext_md5 = Md5Hasher::digest_upper_hex(&target_ext);

        let work_ext = dir.join("scattered_extents.dat");
        fs::write(&work_ext, &origin_ext).unwrap();

        // Set high dirty ratio (90%) so ONLY `max_overwrite_extents = 512` triggers!
        let extent_limits = InPlaceMergeLimits {
            min_origin_bytes: 16 * 1024 * 1024,
            erase_block_bytes: 8 * 1024 * 1024,
            max_overwrite_extents: 512,
            max_dirty_erase_ratio_bps: 9000,
        };
        let budget = InPlaceMemoryBudget::default();

        let direct_ext = try_apply_xdelta3_inplace_with_hook(
            &work_ext,
            io::Cursor::new(&delta_ext),
            &extent_limits,
            &budget,
            |_| {},
        )
        .unwrap();
        assert_eq!(
            direct_ext,
            InPlaceAttempt::Fallback(InPlaceFallbackReason::TooManyOverwriteExtents {
                extents: 513,
                max_allowed: 512,
            })
        );
        // Original file MUST remain 100% untouched on early abort, and memory budget returned to 0!
        assert_eq!(fs::read(&work_ext).unwrap(), origin_ext);
        assert!(!inplace_journal_path_for(&work_ext).exists());
        assert_eq!(budget.used_bytes(), 0);

        // Full auto dispatcher seamlessly completes via 1-Read-3-Compute CoW!
        let auto_ext = apply_xdelta3_auto_with_fallback(
            &work_ext,
            || Ok(io::Cursor::new(&delta_ext)),
            Some(&orig_ext_md5),
            Some(&res_ext_md5),
            256 * 1024,
            &extent_limits,
            &budget,
            |_| {},
        )
        .unwrap();
        assert!(matches!(
            auto_ext,
            AutoMergeOutcome::AtomicCow {
                fallback_reason: Some(InPlaceFallbackReason::TooManyOverwriteExtents { .. }),
                ..
            }
        ));
        assert_eq!(sha256_hex(&fs::read(&work_ext).unwrap()), sha256_hex(&target_ext));

        // --------------------------------------------------------------------
        // Case 2: Erase-block dirty ratio (`28%` > MicroSD `25%`, but <= NVMe `30%`)!
        // Build a 25 x 64 KiB = 1600 KiB file (`25` erase blocks of `64 KiB`).
        // Touch `7` erase blocks (`7 / 25 = 28.0%`) in 7 extents (`<= 512`):
        // - RemovableFlash (`2500 bps` = 25%) MUST early-abort & fall back!
        // - NvmeSsd (`3000 bps` = 30%) MUST succeed in-place!
        // --------------------------------------------------------------------
        let blk = 64 * 1024usize;
        let origin_rat = deterministic_bytes(0x2800_2500, 25 * blk);
        let mut target_rat = origin_rat.clone();
        for b in 0..7usize {
            let off = b * blk;
            target_rat[off..off + 16 * 1024]
                .copy_from_slice(&deterministic_bytes(0x9900 + b as u64, 16 * 1024));
        }
        let delta_rat = build_16k_window_vcdiff(&origin_rat, &target_rat, true);
        let orig_rat_md5 = Md5Hasher::digest_upper_hex(&origin_rat);
        let res_rat_md5 = Md5Hasher::digest_upper_hex(&target_rat);

        let flash_limits = InPlaceMergeLimits {
            min_origin_bytes: 256 * 1024,
            erase_block_bytes: blk as u64,
            max_overwrite_extents: 512,
            max_dirty_erase_ratio_bps: INPLACE_MAX_DIRTY_RATIO_BPS_FLASH, // 25%
        };
        let ssd_limits = InPlaceMergeLimits {
            max_dirty_erase_ratio_bps: INPLACE_MAX_DIRTY_RATIO_BPS_SSD, // 30%
            ..flash_limits
        };

        let work_flash = dir.join("ratio_flash.dat");
        fs::write(&work_flash, &origin_rat).unwrap();
        let flash_out = apply_xdelta3_auto_with_fallback(
            &work_flash,
            || Ok(io::Cursor::new(&delta_rat)),
            Some(&orig_rat_md5),
            Some(&res_rat_md5),
            128 * 1024,
            &flash_limits,
            &budget,
            |_| {},
        )
        .unwrap();
        assert!(matches!(
            flash_out,
            AutoMergeOutcome::AtomicCow {
                fallback_reason: Some(InPlaceFallbackReason::DirtyEraseRatioExceeded { .. }),
                ..
            }
        ));
        assert_eq!(fs::read(&work_flash).unwrap(), target_rat);

        let work_ssd = dir.join("ratio_ssd.dat");
        fs::write(&work_ssd, &origin_rat).unwrap();
        let ssd_out = apply_xdelta3_auto_with_fallback(
            &work_ssd,
            || Ok(io::Cursor::new(&delta_rat)),
            Some(&orig_rat_md5),
            Some(&res_rat_md5),
            128 * 1024,
            &ssd_limits,
            &budget,
            |_| {},
        )
        .unwrap();
        assert!(matches!(ssd_out, AutoMergeOutcome::InPlaceFast(_)));
        assert_eq!(fs::read(&work_ssd).unwrap(), target_rat);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inplace_copy_hazard_write_after_read_and_vcd_target_overlay_oracle() {
        let dir = std::env::temp_dir().join(format!(
            "sharlayan-inplace-copy-hazard-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 1. Synthetic Write-Before-Read COPY hazard + VCD_TARGET overlay test:
        // - Origin: 8 x 32 KiB = 256 KiB.
        // - Window 0 (0..32 KiB): completely overwritten with brand-new literal bytes!
        // - Windows 1..6 (32..224 KiB): pure identity COPY from origin (unchanged).
        // - Window 7 (224..256 KiB): `WIN_VCD_SOURCE` COPY reading `origin[0..32 KiB)` (which Window 0 overwrites!).
        //   If Window 0 were written to disk before Window 7 read `origin[0..32 KiB)`, Window 7 would be corrupted!
        // - Window 8 (256..288 KiB, tail append): `WIN_VCD_TARGET` COPY reading `target[16..48 KiB)`
        //   (straddling modified Window 0 `[16..32 KiB)` AND untouched identity Window 1 `[32..48 KiB)`)!
        let win = 32 * 1024usize;
        let origin = deterministic_bytes(0xCAFE_1111, 8 * win);
        let new_w0 = deterministic_bytes(0xCAFE_2222, win);

        let mut builder = SynthVcdiffBuilder::new();
        let mut expected = Vec::new();

        // Window 0: overwrite 0..32 KiB
        builder.add_window(0, 0, 0, &new_w0, &[SynthOp::Add(&new_w0)]);
        expected.extend_from_slice(&new_w0);

        // Windows 1..=6: unchanged identity copies
        for w in 1..=6usize {
            let s = &origin[w * win..(w + 1) * win];
            builder.add_window(
                WIN_VCD_SOURCE,
                (w * win) as u64,
                win,
                s,
                &[SynthOp::CopySelf { addr: 0, len: win }],
            );
            expected.extend_from_slice(s);
        }

        // Window 7: copies ORIGINAL `origin[0..32 KiB)` into `[224..256 KiB)`!
        let orig_w0 = &origin[0..win];
        builder.add_window(
            WIN_VCD_SOURCE,
            0,
            win,
            orig_w0,
            &[SynthOp::CopySelf { addr: 0, len: win }],
        );
        expected.extend_from_slice(orig_w0);

        // Window 8 (tail append): `WIN_VCD_TARGET` straddling modified W0 + unchanged W1!
        let w8_target = expected[16 * 1024..48 * 1024].to_vec();
        builder.add_window(
            WIN_VCD_TARGET,
            16 * 1024,
            win,
            &w8_target,
            &[SynthOp::CopySelf { addr: 0, len: win }],
        );
        expected.extend_from_slice(&w8_target);

        let hazard_delta = builder.finish();
        assert_eq!(decode_vcdiff_in_memory(&origin, &hazard_delta).unwrap(), expected);

        let work = dir.join("hazard.dat");
        fs::write(&work, &origin).unwrap();
        let limits = InPlaceMergeLimits {
            min_origin_bytes: 64 * 1024,
            erase_block_bytes: 128 * 1024,
            max_overwrite_extents: 512,
            max_dirty_erase_ratio_bps: 10_000,
        };
        let budget = InPlaceMemoryBudget::default();

        let attempt = try_apply_xdelta3_inplace_with_hook(
            &work,
            io::Cursor::new(&hazard_delta),
            &limits,
            &budget,
            |_| {},
        )
        .expect("COPY hazard + VCD_TARGET overlay in-place merge must succeed");
        assert!(matches!(attempt, InPlaceAttempt::Applied(_)));
        assert_eq!(sha256_hex(&fs::read(&work).unwrap()), sha256_hex(&expected));

        // 2. Differential oracle against real system `xdelta3` CLI (`-W 16384`) when available!
        let has_xdelta3 = Command::new("xdelta3")
            .arg("-V")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if has_xdelta3 {
            // 2 MiB V1 -> V2 where head [0..48 KiB] is overwritten AND copied to tail [2 MiB..2 MiB + 48 KiB]
            let v1 = deterministic_bytes(0x7788_0001, 2 * 1024 * 1024);
            let mut v2 = v1.clone();
            v2[0..48 * 1024].copy_from_slice(&deterministic_bytes(0x7788_0002, 48 * 1024));
            v2.extend_from_slice(&v1[0..48 * 1024]);

            let v1_p = dir.join("xd_v1.dat");
            let v2_p = dir.join("xd_v2.dat");
            let d_p = dir.join("xd.delta");
            let work_xd = dir.join("xd_inplace.dat");
            fs::write(&v1_p, &v1).unwrap();
            fs::write(&v2_p, &v2).unwrap();
            fs::write(&work_xd, &v1).unwrap();

            let st = Command::new("xdelta3")
                .args(["-e", "-f", "-S", "none", "-B", "2097152", "-W", "16384", "-s"])
                .arg(&v1_p)
                .arg(&v2_p)
                .arg(&d_p)
                .status()
                .unwrap();
            assert!(st.success());

            let xd_attempt = try_apply_xdelta3_inplace_with_hook(
                &work_xd,
                File::open(&d_p).unwrap(),
                &limits,
                &budget,
                |_| {},
            )
            .unwrap();
            assert!(matches!(xd_attempt, InPlaceAttempt::Applied(_)));
            assert_eq!(sha256_hex(&fs::read(&work_xd).unwrap()), sha256_hex(&v2));
        } else {
            assert!(
                std::env::var_os("SHARLAYAN_CI_REQUIRE_XDELTA3").is_none(),
                "SHARLAYAN_CI_REQUIRE_XDELTA3=1 is set, but `xdelta3` CLI was not found on PATH"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inplace_journal_crash_recovery_handles_incomplete_journal_mid_write_and_shrink() {
        let dir = std::env::temp_dir().join(format!(
            "sharlayan-inplace-journal-recovery-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let limits = InPlaceMergeLimits {
            min_origin_bytes: 64 * 1024,
            erase_block_bytes: 128 * 1024,
            max_overwrite_extents: 512,
            max_dirty_erase_ratio_bps: 10_000,
        };
        let budget = InPlaceMemoryBudget::default();

        let origin = deterministic_bytes(0xABCD_0001, 512 * 1024);
        let orig_sha = sha256_hex(&origin);

        // Build multi-extent + tail-append target so `AbortMidTargetOverwrite` leaves target half-mutated
        let mut target_grow = origin.clone();
        target_grow[0..32 * 1024].copy_from_slice(&deterministic_bytes(0xABCD_0002, 32 * 1024));
        target_grow[128 * 1024..160 * 1024]
            .copy_from_slice(&deterministic_bytes(0xABCD_0003, 32 * 1024));
        target_grow.extend_from_slice(&deterministic_bytes(0xABCD_0004, 64 * 1024));
        let delta_grow = build_16k_window_vcdiff(&origin, &target_grow, true);

        let sub = dir.join("game/sqpack/ffxiv");
        fs::create_dir_all(&sub).unwrap();
        let work = sub.join("040000.win32.dat0");
        let jnl = inplace_journal_path_for(&work);

        // --------------------------------------------------------------------
        // Fault 1: Crash mid-journal write (before trailer & fsync; target untouched)
        // --------------------------------------------------------------------
        fs::write(&work, &origin).unwrap();
        let err1 = try_apply_xdelta3_inplace_with_fault(
            &work,
            io::Cursor::new(&delta_grow),
            &limits,
            &budget,
            InPlaceFaultInjection::AbortMidJournalWrite,
            |_| {},
        )
        .unwrap_err();
        assert!(err1.contains("AbortMidJournalWrite"));
        assert!(jnl.exists(), "partial journal should exist on disk after crash");
        assert_eq!(sha256_hex(&fs::read(&work).unwrap()), orig_sha);

        let rolled_back_1 = recover_all_pending_inplace_journals(&dir).unwrap();
        assert_eq!(
            rolled_back_1, 0,
            "incomplete journal must be discarded cleanly without rolling back untouched target"
        );
        assert!(!jnl.exists());
        assert_eq!(sha256_hex(&fs::read(&work).unwrap()), orig_sha);

        // --------------------------------------------------------------------
        // Fault 2: Crash AFTER `fsync(journal)` and halfway through overwriting `<target>`!
        // --------------------------------------------------------------------
        let err2 = try_apply_xdelta3_inplace_with_fault(
            &work,
            io::Cursor::new(&delta_grow),
            &limits,
            &budget,
            InPlaceFaultInjection::AbortMidTargetOverwrite,
            |_| {},
        )
        .unwrap_err();
        assert!(err2.contains("AbortMidTargetOverwrite"));
        assert!(jnl.exists(), "committed Undo Journal must remain on disk");
        assert_ne!(
            sha256_hex(&fs::read(&work).unwrap()),
            orig_sha,
            "target file must genuinely be half-overwritten before recovery"
        );

        let rolled_back_2 = recover_all_pending_inplace_journals(&dir).unwrap();
        assert_eq!(rolled_back_2, 1);
        assert!(!jnl.exists());
        assert_eq!(
            sha256_hex(&fs::read(&work).unwrap()),
            orig_sha,
            "Undo Journal rollback must restore 100% bit-for-bit original V1 file!"
        );

        // Re-running update cleanly after rollback must produce exact V2 `target_grow`!
        let ok_grow = try_apply_xdelta3_inplace_with_hook(
            &work,
            io::Cursor::new(&delta_grow),
            &limits,
            &budget,
            |_| {},
        )
        .unwrap();
        assert!(matches!(ok_grow, InPlaceAttempt::Applied(_)));
        assert_eq!(sha256_hex(&fs::read(&work).unwrap()), sha256_hex(&target_grow));

        // --------------------------------------------------------------------
        // Fault 3: File SHRINK (`final_target_size < orig_size`) crash after `set_len`!
        // --------------------------------------------------------------------
        fs::write(&work, &origin).unwrap();
        let mut target_shrink = origin[..384 * 1024].to_vec(); // Shrinks 512 KiB -> 384 KiB!
        target_shrink[0..16 * 1024].copy_from_slice(&deterministic_bytes(0xABCD_9999, 16 * 1024));
        let delta_shrink = build_16k_window_vcdiff(&origin, &target_shrink, true);

        let err3 = try_apply_xdelta3_inplace_with_fault(
            &work,
            io::Cursor::new(&delta_shrink),
            &limits,
            &budget,
            InPlaceFaultInjection::AbortMidTargetOverwrite,
            |_| {},
        )
        .unwrap_err();
        assert!(err3.contains("AbortMidTargetOverwrite"));
        assert_eq!(
            fs::metadata(&work).unwrap().len(),
            384 * 1024,
            "file must be truncated to 384 KiB at crash point"
        );
        assert!(jnl.exists());

        let rolled_back_3 = recover_all_pending_inplace_journals(&dir).unwrap();
        assert_eq!(rolled_back_3, 1);
        assert_eq!(fs::metadata(&work).unwrap().len(), 512 * 1024);
        assert_eq!(
            sha256_hex(&fs::read(&work).unwrap()),
            orig_sha,
            "shrunk file rollback must restore truncated tail bytes and exact 512 KiB length!"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inplace_shared_memory_budget_enforces_cap_across_concurrent_workers_and_never_leaks() {
        let dir = std::env::temp_dir().join(format!(
            "sharlayan-inplace-budget-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Tight 128 KiB global memory budget:
        // - File A changes only 32 KiB -> fits in budget -> runs `InPlaceFast`!
        // - File B changes 192 KiB -> exceeds 128 KiB cap -> falls back to `AtomicCow`!
        // - Parallel 4-worker execution with `96 KiB` each on a `192 KiB` cap -> <= 2 in-place at once,
        //   all 4 finish identical to ground truth, and `budget.used_bytes() == 0`!
        let budget = InPlaceMemoryBudget::new(192 * 1024);
        let limits = InPlaceMergeLimits {
            min_origin_bytes: 64 * 1024,
            erase_block_bytes: 64 * 1024,
            max_overwrite_extents: 512,
            max_dirty_erase_ratio_bps: 10_000,
        };

        let origin = deterministic_bytes(0xB0D6_E700, 512 * 1024);
        let orig_md5 = Md5Hasher::digest_upper_hex(&origin);

        // Single file exceeding 192 KiB budget (256 KiB dirty) -> guaranteed MemoryBudgetExceeded fallback
        let mut target_big = origin.clone();
        target_big[0..256 * 1024].copy_from_slice(&deterministic_bytes(0xB0D6_E701, 256 * 1024));
        let delta_big = build_16k_window_vcdiff(&origin, &target_big, true);
        let big_md5 = Md5Hasher::digest_upper_hex(&target_big);
        let big_path = dir.join("over_budget.dat");
        fs::write(&big_path, &origin).unwrap();

        let big_out = apply_xdelta3_auto_with_fallback(
            &big_path,
            || Ok(io::Cursor::new(&delta_big)),
            Some(&orig_md5),
            Some(&big_md5),
            64 * 1024,
            &limits,
            &budget,
            |_| {},
        )
        .unwrap();
        assert!(matches!(
            big_out,
            AutoMergeOutcome::AtomicCow {
                fallback_reason: Some(InPlaceFallbackReason::MemoryBudgetExceeded { .. }),
                ..
            }
        ));
        assert_eq!(fs::read(&big_path).unwrap(), target_big);
        assert_eq!(budget.used_bytes(), 0);

        // Concurrent 4 workers each needing 96 KiB against shared 192 KiB budget
        let mut target_med = origin.clone();
        target_med[0..96 * 1024].copy_from_slice(&deterministic_bytes(0xB0D6_E702, 96 * 1024));
        let delta_med = build_16k_window_vcdiff(&origin, &target_med, true);
        let med_md5 = Md5Hasher::digest_upper_hex(&target_med);

        let worker_paths: Vec<PathBuf> = (0..4)
            .map(|i| {
                let p = dir.join(format!("worker_{i}.dat"));
                fs::write(&p, &origin).unwrap();
                p
            })
            .collect();

        std::thread::scope(|s| {
            for p in &worker_paths {
                let d_ref = &delta_med;
                let o_md5 = orig_md5.as_str();
                let r_md5 = med_md5.as_str();
                let lim = &limits;
                let bdg = &budget;
                s.spawn(move || {
                    let res = apply_xdelta3_auto_with_fallback(
                        p,
                        || Ok(io::Cursor::new(d_ref)),
                        Some(o_md5),
                        Some(r_md5),
                        64 * 1024,
                        lim,
                        bdg,
                        |_| {},
                    )
                    .unwrap();
                    assert!(matches!(
                        res,
                        AutoMergeOutcome::InPlaceFast(_) | AutoMergeOutcome::AtomicCow { .. }
                    ));
                });
            }
        });

        for p in &worker_paths {
            assert_eq!(fs::read(p).unwrap(), target_med);
        }
        assert_eq!(
            budget.used_bytes(),
            0,
            "shared memory budget must return to 0 after concurrent workers complete"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inplace_fails_closed_on_adler32_corruption_without_falling_back_or_mutating_target() {
        let dir = std::env::temp_dir().join(format!(
            "sharlayan-inplace-adler-failclosed-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let origin = deterministic_bytes(0xAD1E_3201, 256 * 1024);
        let mut target = origin.clone();
        target[0..32 * 1024].copy_from_slice(&deterministic_bytes(0xAD1E_3202, 32 * 1024));
        let mut delta = build_16k_window_vcdiff(&origin, &target, true);

        // Flip a payload byte inside the first changed window's ADD data so VCD_ADLER32 fails!
        delta[30] ^= 0x55;

        let work = dir.join("tampered.dat");
        fs::write(&work, &origin).unwrap();

        let limits = InPlaceMergeLimits {
            min_origin_bytes: 64 * 1024,
            erase_block_bytes: 64 * 1024,
            max_overwrite_extents: 512,
            max_dirty_erase_ratio_bps: 10_000,
        };
        let budget = InPlaceMemoryBudget::new(4 * 1024 * 1024);
        let orig_md5 = Md5Hasher::digest_upper_hex(&origin);
        let res_md5 = Md5Hasher::digest_upper_hex(&target);

        let mut open_calls = 0usize;
        let err = apply_xdelta3_auto_with_fallback(
            &work,
            || {
                open_calls += 1;
                Ok(io::Cursor::new(&delta))
            },
            Some(&orig_md5),
            Some(&res_md5),
            64 * 1024,
            &limits,
            &budget,
            |_| {},
        )
        .expect_err("corrupted delta window must fail closed with Adler32 error");

        assert!(err.contains("Adler32 mismatch"), "unexpected err: {err}");
        assert_eq!(
            open_calls, 1,
            "corrupted delta must fail closed immediately without falling back to second stream"
        );
        assert_eq!(fs::read(&work).unwrap(), origin);
        assert!(!inplace_journal_path_for(&work).exists());
        assert_eq!(budget.used_bytes(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    fn assert_no_sd_tmp_leftovers(dir: &Path) {
        let leaks: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".sharlayan.tmp"))
            .map(|e| e.path())
            .collect();
        assert!(leaks.is_empty(), "leaked .sharlayan.tmp files: {leaks:?}");
    }

    #[test]
    fn one_way_ssd_relay_commits_atomically_and_reclaims_staging() {
        let dir =
            std::env::temp_dir().join(format!("sharlayan-relay-pipeline-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let sd = dir.join("sd");
        let ssd = dir.join("ssd");
        fs::create_dir_all(&sd).unwrap();
        fs::create_dir_all(&ssd).unwrap();

        // Real updater topology: origin and target are the SAME path on the half-duplex SD card.
        let work = sd.join("0a0000.win32.dat0");
        let origin = deterministic_bytes(0x5D01_0001, 384 * 1024);
        fs::write(&work, &origin).unwrap();

        let banner = b"SHARLAYAN_RELAY_STAGE_B";
        let mut expected = origin[128 * 1024..256 * 1024].to_vec();
        expected.extend_from_slice(banner);
        expected.extend_from_slice(&origin[192 * 1024..320 * 1024]);
        let mut builder = SynthVcdiffBuilder::new();
        builder.add_window(
            WIN_VCD_SOURCE,
            128 * 1024,
            192 * 1024,
            &expected,
            &[
                SynthOp::CopySelf {
                    addr: 0,
                    len: 128 * 1024,
                },
                SynthOp::Add(banner),
                SynthOp::CopySelf {
                    addr: 64 * 1024,
                    len: 128 * 1024,
                },
            ],
        );
        let delta = builder.finish();
        let orig_md5 = Md5Hasher::digest_upper_hex(&origin);
        let res_md5 = Md5Hasher::digest_upper_hex(&expected);

        let mut cursors: Vec<u64> = Vec::new();
        let stats = apply_xdelta3_file_1read3compute_relay_with_hook(
            &work,
            &delta[..],
            &work,
            &ssd,
            Some(&orig_md5),
            Some(&res_md5),
            64 * 1024,
            |c| cursors.push(c),
        )
        .unwrap();

        assert_eq!(stats.windows_decoded, 1);
        assert_eq!(stats.fallback_seeks, 0);
        assert_eq!(fs::read(&work).unwrap(), expected);

        // Phase B copy progress rides the same cursor hook monotonically after Phase A finishes,
        // ending at `origin_bytes + relayed_bytes`.
        assert!(cursors.len() >= 2, "expected Phase A + Phase B progress");
        for pair in cursors.windows(2) {
            assert!(pair[0] <= pair[1], "cursor went backwards: {pair:?}");
        }
        assert_eq!(
            *cursors.last().unwrap(),
            (origin.len() + expected.len()) as u64
        );

        // Relay staging fully reclaimed and no `.sharlayan.tmp` leaked beside the target.
        assert!(fs::read_dir(&ssd).unwrap().next().is_none());
        assert_no_sd_tmp_leftovers(&sd);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_way_ssd_relay_md5_failure_keeps_origin_intact_and_cleans_relay() {
        let dir =
            std::env::temp_dir().join(format!("sharlayan-relay-md5-fail-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let sd = dir.join("sd");
        let ssd = dir.join("ssd");
        fs::create_dir_all(&sd).unwrap();
        fs::create_dir_all(&ssd).unwrap();

        let work = sd.join("0a0000.win32.dat0");
        let origin = deterministic_bytes(0x5D01_0002, 96 * 1024);
        fs::write(&work, &origin).unwrap();

        let mut expected = origin[..48 * 1024].to_vec();
        expected.extend_from_slice(b"PATCHED_BY_RELAY");
        let mut builder = SynthVcdiffBuilder::new();
        builder.add_window(
            WIN_VCD_SOURCE,
            0,
            48 * 1024,
            &expected,
            &[
                SynthOp::CopySelf {
                    addr: 0,
                    len: 48 * 1024,
                },
                SynthOp::Add(b"PATCHED_BY_RELAY"),
            ],
        );
        let delta = builder.finish();
        let orig_md5 = Md5Hasher::digest_upper_hex(&origin);
        let res_md5 = Md5Hasher::digest_upper_hex(&expected);

        let assert_clean = |work: &Path, expected_origin: &[u8]| {
            assert_eq!(fs::read(work).unwrap(), expected_origin);
            assert!(fs::read_dir(&ssd).unwrap().next().is_none());
            assert_no_sd_tmp_leftovers(&sd);
        };

        // Result MD5 mismatch aborts after Phase A and never starts Phase B.
        let res_err = apply_xdelta3_file_1read3compute_relay_with_hook(
            &work,
            &delta[..],
            &work,
            &ssd,
            Some(&orig_md5),
            Some("00000000000000000000000000000000"),
            64 * 1024,
            |_| {},
        )
        .unwrap_err();
        assert!(
            res_err.contains("Result MD5 mismatch"),
            "unexpected relay error: {res_err}"
        );
        assert_clean(&work, &origin);

        // Origin MD5 mismatch likewise aborts with the relay file reclaimed.
        let orig_err = apply_xdelta3_file_1read3compute_relay_with_hook(
            &work,
            &delta[..],
            &work,
            &ssd,
            Some("00000000000000000000000000000000"),
            Some(&res_md5),
            64 * 1024,
            |_| {},
        )
        .unwrap_err();
        assert!(
            orig_err.contains("Origin MD5 mismatch"),
            "unexpected relay error: {orig_err}"
        );
        assert_clean(&work, &origin);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn relay_phase_b_never_touches_origin_and_fails_safe_when_commit_blocked() {
        let dir =
            std::env::temp_dir().join(format!("sharlayan-relay-phase-b-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let sd = dir.join("sd");
        let ssd = dir.join("ssd");
        fs::create_dir_all(&sd).unwrap();
        fs::create_dir_all(&ssd).unwrap();

        // (a) Phase B in complete isolation: NO origin file exists anywhere — the copy-back is a
        // pure sequential write of the relay file and structurally cannot read the origin.
        let target = sd.join("standalone.dat");
        let payload = deterministic_bytes(0x5D02_0001, 200 * 1024);
        let relay = ssd.join(format!(
            ".standalone.dat.1.1.aaaaaaaa.0{}",
            RELAY_MERGED_SUFFIX
        ));
        fs::write(&relay, &payload).unwrap();
        let mut cursors: Vec<u64> = Vec::new();
        commit_relayed_stage(&relay, &target, None, 64 * 1024, 0, &mut |c| {
            cursors.push(c)
        })
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), payload);
        assert!(
            !relay.exists(),
            "relay staging file must be deleted after commit"
        );
        assert_eq!(*cursors.last().unwrap(), payload.len() as u64);
        assert_no_sd_tmp_leftovers(&sd);

        // (b) Full pipeline where Phase B cannot commit (target path is a directory): the old
        // target stays intact and both the fresh SD tmp and the relay file are reclaimed.
        let origin_file = sd.join("origin.dat");
        let origin = deterministic_bytes(0x5D02_0002, 128 * 1024);
        fs::write(&origin_file, &origin).unwrap();
        let blocked = sd.join("blocked_target");
        fs::create_dir(&blocked).unwrap();

        let mut expected = origin[..64 * 1024].to_vec();
        expected.extend_from_slice(b"RELAY_COMMIT_BLOCKED");
        let mut builder = SynthVcdiffBuilder::new();
        builder.add_window(
            WIN_VCD_SOURCE,
            0,
            64 * 1024,
            &expected,
            &[
                SynthOp::CopySelf {
                    addr: 0,
                    len: 64 * 1024,
                },
                SynthOp::Add(b"RELAY_COMMIT_BLOCKED"),
            ],
        );
        let delta = builder.finish();
        let orig_md5 = Md5Hasher::digest_upper_hex(&origin);
        let res_md5 = Md5Hasher::digest_upper_hex(&expected);

        let err = apply_xdelta3_file_1read3compute_relay_with_hook(
            &origin_file,
            &delta[..],
            &blocked,
            &ssd,
            Some(&orig_md5),
            Some(&res_md5),
            64 * 1024,
            |_| {},
        )
        .unwrap_err();
        assert!(
            err.contains("failed atomic rename"),
            "unexpected relay error: {err}"
        );
        assert!(blocked.is_dir());
        assert!(fs::read_dir(&blocked).unwrap().next().is_none());
        assert_eq!(fs::read(&origin_file).unwrap(), origin);
        assert!(fs::read_dir(&ssd).unwrap().next().is_none());
        assert_no_sd_tmp_leftovers(&sd);

        let _ = fs::remove_dir_all(&dir);
    }
}
