//! Dual-mode client integrity verifier:
//! - **Fast Mode (< 2s)**: Uses `(dev, ino, size, mtime_sec, mtime_nsec) -> md5` index so unchanged
//!   multi-gigabyte `.dat` files are validated via `stat()` in milliseconds without touching flash.
//! - **Deep Mode**: Streams full MD5 across all files using `IoSchedulePolicy` (`concurrency=1` on
//!   half-duplex MicroSD `mmcblk*`, multi-core parallel workers on NVMe SSD).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::md5::{advise_sequential_file, Md5Hasher};
use crate::storage::IoSchedulePolicy;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyMode {
    /// `< 2s` metadata + incremental MD5 index check.
    Fast,
    /// Full byte-level MD5 scan across every manifest file.
    Deep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFileEntry {
    /// Normalized forward-slash path relative to client root (e.g. `game/ffxiv_dx11.exe`).
    pub rel_path: String,
    pub size: u64,
    pub md5_upper: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedFileFingerprint {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
    #[serde(default)]
    pub ctime_sec: i64,
    #[serde(default)]
    pub ctime_nsec: i64,
    pub md5_upper: String,
}

/// Maximum retention window (`30 days`) for `Faster` (`注重速度`) in-place modification entries.
pub const RECENT_UNVERIFIED_MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;

/// Maximum number of distinct `to_v3` patch versions retained in [`VerifyIndex`]'s `recent_unverified` table.
pub const RECENT_UNVERIFIED_MAX_VERSIONS: usize = 5;

/// Record tracking a file patched via `Faster` (`注重速度`) in-place merge that skipped full-file `ResultMD5`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentUnverifiedEntry {
    pub rel_path: String,
    pub patched_at: u64,
    pub to_v3: String,
}

pub fn current_unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn parse_dotted_v3_key(raw: &str) -> Vec<u64> {
    raw.trim()
        .split('.')
        .map(|seg| seg.parse::<u64>().unwrap_or(0))
        .collect()
}

mod index_store {
    use super::*;

    /// Single-file atomic integrity & in-place modification index (`~/.cache/sharlayan/verify-cn-<hash>.json`).
    ///
    /// Encapsulation Invariants (enforced by private fields + `load_from` sanitization):
    /// 1. **Strict Mutual Exclusion**: Any normalized `rel_path` can exist in `entries` (verified
    ///    `stat + MD5` fingerprint) OR in `recent_unverified` (in-place patched without full `ResultMD5`),
    ///    NEVER in both simultaneously.
    /// 2. **No Split-Brain**: Both tables share a single `.tmp` + `fsync` + atomic `rename` commit.
    /// 3. **100% Legacy JSON Compatibility**: `#[serde(default)]` seamlessly loads older `verify-cn-*.json`
    ///    files lacking `recent_unverified`, and omits the field when empty.
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
    pub struct VerifyIndex {
        pub version: u32,
        #[serde(default)]
        entries: BTreeMap<String, CachedFileFingerprint>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        recent_unverified: BTreeMap<String, RecentUnverifiedEntry>,
    }

    impl VerifyIndex {
        pub fn load_from(path: &Path) -> Self {
            let mut idx = fs::read_to_string(path)
                .ok()
                .and_then(|s| serde_json::from_str::<Self>(&s).ok())
                .unwrap_or_else(|| Self {
                    version: 1,
                    entries: BTreeMap::new(),
                    recent_unverified: BTreeMap::new(),
                });
            if idx.version == 0 {
                idx.version = 1;
            }
            idx.enforce_mutual_exclusion();
            idx
        }

        pub fn save_to(&self, path: &Path) -> Result<(), String> {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("failed creating verify index dir: {e}"))?;
                }
            }
            let json = serde_json::to_string(self)
                .map_err(|e| format!("failed serializing verify index: {e}"))?;
            let (mut f, tmp) = crate::patch::create_exclusive_patch_temp_file(path)?;
            let res = (|| -> Result<(), String> {
                use std::io::Write as _;
                f.write_all(json.as_bytes())
                    .map_err(|e| format!("failed writing verify index {}: {e}", tmp.display()))?;
                f.sync_all()
                    .map_err(|e| format!("failed syncing verify index {}: {e}", tmp.display()))?;
                drop(f);
                fs::rename(&tmp, path).map_err(|e| {
                    format!("failed committing verify index {}: {e}", path.display())
                })?;
                crate::patch::sync_parent_dir(path);
                Ok(())
            })();
            if res.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            res
        }

        /// Ensures any key present in `recent_unverified` is evicted from `entries` (fail-safe on load).
        fn enforce_mutual_exclusion(&mut self) {
            if self.recent_unverified.is_empty() {
                return;
            }
            let normalized_recent: BTreeMap<String, RecentUnverifiedEntry> =
                std::mem::take(&mut self.recent_unverified)
                    .into_iter()
                    .map(|(k, mut v)| {
                        let norm = normalize_rel_path(&k);
                        v.rel_path = norm.clone();
                        (norm, v)
                    })
                    .collect();
            for rel in normalized_recent.keys() {
                self.entries.remove(rel);
            }
            self.recent_unverified = normalized_recent;
        }

        /// Looks up a trusted verified fingerprint for `rel_path`.
        /// Always returns `None` if `rel_path` is tracked in `recent_unverified`.
        pub fn get_verified(&self, rel_path: &str) -> Option<&CachedFileFingerprint> {
            let norm = normalize_rel_path(rel_path);
            if self.recent_unverified.contains_key(&norm) {
                return None;
            }
            self.entries.get(&norm)
        }

        pub fn contains_verified(&self, rel_path: &str) -> bool {
            self.get_verified(rel_path).is_some()
        }

        /// Records a verified `(stat + MD5)` fingerprint and atomically clears any `recent_unverified` record.
        pub fn insert_verified_fingerprint(
            &mut self,
            rel_path: &str,
            mut fp: CachedFileFingerprint,
        ) {
            if self.version == 0 {
                self.version = 1;
            }
            let norm = normalize_rel_path(rel_path);
            fp.md5_upper = fp.md5_upper.to_ascii_uppercase();
            self.recent_unverified.remove(&norm);
            self.entries.insert(norm, fp);
        }

        /// Stats `full_path` on disk, records its verified MD5 fingerprint, and clears any `recent_unverified` record.
        pub fn record_known_file(&mut self, rel_path: &str, full_path: &Path, md5_upper: String) {
            if let Ok(meta) = fs::metadata(full_path) {
                self.insert_verified_fingerprint(
                    rel_path,
                    CachedFileFingerprint {
                        dev: meta.dev(),
                        ino: meta.ino(),
                        size: meta.len(),
                        mtime_sec: meta.mtime(),
                        mtime_nsec: meta.mtime_nsec(),
                        ctime_sec: meta.ctime(),
                        ctime_nsec: meta.ctime_nsec(),
                        md5_upper,
                    },
                );
            }
        }

        /// Marks `rel_path` as patched via `Faster` in-place merge without full-file `ResultMD5`:
        /// atomically evicts any trusted fingerprint from `entries`, inserts into `recent_unverified`,
        /// and prunes expired (`> 30 days`) or older (`> 5` versions) records in `O(K)`.
        pub fn record_inplace_skip_md5(&mut self, rel_path: &str, patched_at: u64, to_v3: &str) {
            if self.version == 0 {
                self.version = 1;
            }
            let norm = normalize_rel_path(rel_path);
            self.entries.remove(&norm);
            self.recent_unverified.insert(
                norm.clone(),
                RecentUnverifiedEntry {
                    rel_path: norm,
                    patched_at,
                    to_v3: to_v3.trim().to_string(),
                },
            );
            self.prune_recent_unverified(patched_at);
        }

        /// Removes `rel_path` from both `entries` and `recent_unverified` (e.g. when deleted by a patch manifest).
        pub fn remove_file(&mut self, rel_path: &str) {
            let norm = normalize_rel_path(rel_path);
            self.entries.remove(&norm);
            self.recent_unverified.remove(&norm);
        }

        pub fn recent_unverified_is_empty(&self) -> bool {
            self.recent_unverified.is_empty()
        }

        pub fn recent_unverified_len(&self) -> usize {
            self.recent_unverified.len()
        }

        pub fn has_recent_unverified(&self, rel_path: &str) -> bool {
            self.recent_unverified
                .contains_key(&normalize_rel_path(rel_path))
        }

        pub fn get_recent_unverified(&self, rel_path: &str) -> Option<&RecentUnverifiedEntry> {
            self.recent_unverified.get(&normalize_rel_path(rel_path))
        }

        /// Enforces `<= 30 days` age window AND `<= 5` most recent distinct `to_v3` versions in `O(K)`.
        /// Pruned entries are NOT added to `entries`, so Fast verify will still hash them normally.
        pub fn prune_recent_unverified(&mut self, now_unix_sec: u64) {
            self.recent_unverified.retain(|_, entry| {
                now_unix_sec.saturating_sub(entry.patched_at) <= RECENT_UNVERIFIED_MAX_AGE_SECS
            });

            let mut ver_max_ts: HashMap<String, u64> = HashMap::new();
            for entry in self.recent_unverified.values() {
                ver_max_ts
                    .entry(entry.to_v3.clone())
                    .and_modify(|ts| *ts = (*ts).max(entry.patched_at))
                    .or_insert(entry.patched_at);
            }

            if ver_max_ts.len() > RECENT_UNVERIFIED_MAX_VERSIONS {
                let mut ranked: Vec<(String, u64)> = ver_max_ts.into_iter().collect();
                ranked.sort_by(|(va, tsa), (vb, tsb)| {
                    tsb.cmp(tsa)
                        .then_with(|| parse_dotted_v3_key(vb).cmp(&parse_dotted_v3_key(va)))
                        .then_with(|| vb.cmp(va))
                });
                let allowed: HashSet<String> = ranked
                    .into_iter()
                    .take(RECENT_UNVERIFIED_MAX_VERSIONS)
                    .map(|(v, _)| v)
                    .collect();
                self.recent_unverified
                    .retain(|_, entry| allowed.contains(&entry.to_v3));
            }
        }

        pub(super) fn retain_recent_unverified_in_set(&mut self, valid_norm_paths: &HashSet<String>) {
            self.recent_unverified
                .retain(|rel, _| valid_norm_paths.contains(rel));
        }

        #[cfg(test)]
        pub(super) fn test_clear_verified_ctime(&mut self, rel_path: &str) {
            if let Some(fp) = self.entries.get_mut(&normalize_rel_path(rel_path)) {
                fp.ctime_sec = 0;
                fp.ctime_nsec = 0;
            }
        }
    }
}

pub use index_store::VerifyIndex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileIssueKind {
    Missing,
    SizeMismatch { expected: u64, actual: u64 },
    Md5Mismatch { expected: String, actual: String },
    IoError(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileVerifyIssue {
    pub rel_path: String,
    pub kind: FileIssueKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub total_files: usize,
    pub matched_via_stat_cache: usize,
    pub hashed_files: usize,
    pub bytes_hashed: u64,
    pub issues: Vec<FileVerifyIssue>,
}

impl VerifyReport {
    pub fn is_clean(&self) -> bool {
        self.issues.is_empty()
    }
}

pub fn normalize_rel_path(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_string()
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct StatSnapshot {
    dev: u64,
    ino: u64,
    size: u64,
    mtime_sec: i64,
    mtime_nsec: i64,
    ctime_sec: i64,
    ctime_nsec: i64,
}

impl StatSnapshot {
    fn from_metadata(meta: &fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.len(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime_sec: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        }
    }
}

pub fn is_safe_manifest_rel_path(raw: &str) -> bool {
    let norm = raw.trim().replace('\\', "/");
    if norm.is_empty() || norm.starts_with('/') || norm.contains(':') {
        return false;
    }
    let mut has_normal = false;
    for comp in Path::new(&norm).components() {
        match comp {
            std::path::Component::Normal(_) => has_normal = true,
            _ => return false,
        }
    }
    has_normal
}

/// Verifies `manifest` against `client_root` according to `mode` and storage `policy`,
/// updating `index` in-place with newly computed file fingerprints.
pub fn verify_manifest_files(
    client_root: &Path,
    manifest: &[ManifestFileEntry],
    mode: VerifyMode,
    policy: &IoSchedulePolicy,
    index: &mut VerifyIndex,
) -> VerifyReport {
    let mut stat_hits = 0usize;
    let mut issues = Vec::new();
    let mut hash_queue: Vec<(ManifestFileEntry, PathBuf, StatSnapshot)> = Vec::new();

    for item in manifest {
        if !is_safe_manifest_rel_path(&item.rel_path) {
            issues.push(FileVerifyIssue {
                rel_path: item.rel_path.clone(),
                kind: FileIssueKind::IoError(format!(
                    "rejected unsafe manifest relative path: {}",
                    item.rel_path
                )),
            });
            continue;
        }
        let rel = normalize_rel_path(&item.rel_path);
        let full = client_root.join(&rel);
        let meta = match fs::metadata(&full) {
            Ok(m) if m.is_file() => m,
            Ok(_) => {
                issues.push(FileVerifyIssue {
                    rel_path: rel,
                    kind: FileIssueKind::Missing,
                });
                continue;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                issues.push(FileVerifyIssue {
                    rel_path: rel,
                    kind: FileIssueKind::Missing,
                });
                continue;
            }
            Err(e) => {
                issues.push(FileVerifyIssue {
                    rel_path: rel,
                    kind: FileIssueKind::IoError(e.to_string()),
                });
                continue;
            }
        };

        let actual_size = meta.len();
        if actual_size != item.size {
            issues.push(FileVerifyIssue {
                rel_path: rel,
                kind: FileIssueKind::SizeMismatch {
                    expected: item.size,
                    actual: actual_size,
                },
            });
            continue;
        }

        let snap = StatSnapshot::from_metadata(&meta);

        if mode == VerifyMode::Fast {
            if let Some(cached) = index.get_verified(&rel) {
                let has_valid_ctime = cached.ctime_sec != 0 || cached.ctime_nsec != 0;
                let ctime_matches = has_valid_ctime
                    && cached.ctime_sec == snap.ctime_sec
                    && cached.ctime_nsec == snap.ctime_nsec;
                if cached.dev == snap.dev
                    && cached.ino == snap.ino
                    && cached.size == snap.size
                    && cached.mtime_sec == snap.mtime_sec
                    && cached.mtime_nsec == snap.mtime_nsec
                    && ctime_matches
                {
                    stat_hits += 1;
                    if !cached.md5_upper.eq_ignore_ascii_case(&item.md5_upper) {
                        issues.push(FileVerifyIssue {
                            rel_path: rel,
                            kind: FileIssueKind::Md5Mismatch {
                                expected: item.md5_upper.clone(),
                                actual: cached.md5_upper.clone(),
                            },
                        });
                    }
                    continue;
                }
            }
        }

        hash_queue.push((
            ManifestFileEntry {
                rel_path: rel,
                size: item.size,
                md5_upper: item.md5_upper.clone(),
            },
            full,
            snap,
        ));
    }

    let hashed_files = hash_queue.len();
    let mut bytes_hashed = 0u64;

    if !hash_queue.is_empty() {
        let workers = policy.file_concurrency.max(1).min(hash_queue.len());
        let buf_bytes = policy.stream_buffer_bytes.clamp(64 * 1024, 8 * 1024 * 1024);

        if workers == 1 {
            let mut buf = vec![0u8; buf_bytes];
            for (entry, full_path, _pre_st) in hash_queue {
                match hash_open_file_with_consistent_stat(&full_path, entry.size, &mut buf) {
                    Ok((actual_md5, verified_st)) => {
                        bytes_hashed += verified_st.size;
                        let matches_manifest = actual_md5.eq_ignore_ascii_case(&entry.md5_upper);
                        if matches_manifest || !index.has_recent_unverified(&entry.rel_path) {
                            index.insert_verified_fingerprint(
                                &entry.rel_path,
                                CachedFileFingerprint {
                                    dev: verified_st.dev,
                                    ino: verified_st.ino,
                                    size: verified_st.size,
                                    mtime_sec: verified_st.mtime_sec,
                                    mtime_nsec: verified_st.mtime_nsec,
                                    ctime_sec: verified_st.ctime_sec,
                                    ctime_nsec: verified_st.ctime_nsec,
                                    md5_upper: actual_md5.clone(),
                                },
                            );
                        }
                        if !matches_manifest {
                            issues.push(FileVerifyIssue {
                                rel_path: entry.rel_path,
                                kind: FileIssueKind::Md5Mismatch {
                                    expected: entry.md5_upper,
                                    actual: actual_md5,
                                },
                            });
                        }
                    }
                    Err(kind) => issues.push(FileVerifyIssue {
                        rel_path: entry.rel_path,
                        kind,
                    }),
                }
            }
        } else {
            let queue = Arc::new(Mutex::new(hash_queue.into_iter()));
            let results = Arc::new(Mutex::new(Vec::new()));

            thread::scope(|s| {
                for _ in 0..workers {
                    let q = Arc::clone(&queue);
                    let r = Arc::clone(&results);
                    s.spawn(move || {
                        let mut buf = vec![0u8; buf_bytes];
                        loop {
                            let next = q.lock().ok().and_then(|mut g| g.next());
                            let Some((entry, full_path, _pre_st)) = next else {
                                break;
                            };
                            let outcome = hash_open_file_with_consistent_stat(
                                &full_path, entry.size, &mut buf,
                            );
                            if let Ok(mut out) = r.lock() {
                                out.push((entry, outcome));
                            }
                        }
                    });
                }
            });

            let mut collected = results
                .lock()
                .map(|mut g| std::mem::take(&mut *g))
                .unwrap_or_default();
            collected.sort_by(|a, b| a.0.rel_path.cmp(&b.0.rel_path));
            for (entry, outcome) in collected {
                match outcome {
                    Ok((actual_md5, verified_st)) => {
                        bytes_hashed += verified_st.size;
                        let matches_manifest = actual_md5.eq_ignore_ascii_case(&entry.md5_upper);
                        if matches_manifest || !index.has_recent_unverified(&entry.rel_path) {
                            index.insert_verified_fingerprint(
                                &entry.rel_path,
                                CachedFileFingerprint {
                                    dev: verified_st.dev,
                                    ino: verified_st.ino,
                                    size: verified_st.size,
                                    mtime_sec: verified_st.mtime_sec,
                                    mtime_nsec: verified_st.mtime_nsec,
                                    ctime_sec: verified_st.ctime_sec,
                                    ctime_nsec: verified_st.ctime_nsec,
                                    md5_upper: actual_md5.clone(),
                                },
                            );
                        }
                        if !matches_manifest {
                            issues.push(FileVerifyIssue {
                                rel_path: entry.rel_path,
                                kind: FileIssueKind::Md5Mismatch {
                                    expected: entry.md5_upper,
                                    actual: actual_md5,
                                },
                            });
                        }
                    }
                    Err(kind) => issues.push(FileVerifyIssue {
                        rel_path: entry.rel_path,
                        kind,
                    }),
                }
            }
        }
    }

    VerifyReport {
        total_files: manifest.len(),
        matched_via_stat_cache: stat_hits,
        hashed_files,
        bytes_hashed,
        issues,
    }
}

/// Phase 1 Targeted Priority Rollback Verification (`两阶段优先回溯修复` Phase 1):
/// - Filters `full_manifest` strictly to entries tracked in `index`'s `recent_unverified` table
///   (removing any obsolete paths no longer present in `full_manifest`).
/// - Runs full byte-level `VerifyMode::Deep` MD5 verification ONLY on those recently modified
///   unverified files, promoting clean files into `entries` (and clearing `recent_unverified`)
///   while retaining any damaged files in `recent_unverified` until single-file repair succeeds.
pub fn verify_recent_unverified_manifest_files(
    client_root: &Path,
    full_manifest: &[ManifestFileEntry],
    policy: &IoSchedulePolicy,
    index: &mut VerifyIndex,
) -> VerifyReport {
    if index.recent_unverified_is_empty() {
        return VerifyReport {
            total_files: 0,
            matched_via_stat_cache: 0,
            hashed_files: 0,
            bytes_hashed: 0,
            issues: Vec::new(),
        };
    }

    let manifest_paths: HashSet<String> = full_manifest
        .iter()
        .map(|e| normalize_rel_path(&e.rel_path))
        .collect();
    index.retain_recent_unverified_in_set(&manifest_paths);

    let targeted: Vec<ManifestFileEntry> = full_manifest
        .iter()
        .filter(|e| index.has_recent_unverified(&e.rel_path))
        .cloned()
        .collect();

    if targeted.is_empty() {
        return VerifyReport {
            total_files: 0,
            matched_via_stat_cache: 0,
            hashed_files: 0,
            bytes_hashed: 0,
            issues: Vec::new(),
        };
    }

    verify_manifest_files(client_root, &targeted, VerifyMode::Deep, policy, index)
}

fn hash_open_file_with_consistent_stat(
    path: &Path,
    expected_size: u64,
    buf: &mut [u8],
) -> Result<(String, StatSnapshot), FileIssueKind> {
    let mut f = File::open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            FileIssueKind::Missing
        } else {
            FileIssueKind::IoError(format!("failed opening {}: {e}", path.display()))
        }
    })?;
    let meta_before = f
        .metadata()
        .map_err(|e| FileIssueKind::IoError(format!("failed fstat on {}: {e}", path.display())))?;
    if !meta_before.is_file() {
        return Err(FileIssueKind::Missing);
    }
    if meta_before.len() != expected_size {
        return Err(FileIssueKind::SizeMismatch {
            expected: expected_size,
            actual: meta_before.len(),
        });
    }
    let snap_before = StatSnapshot::from_metadata(&meta_before);
    advise_sequential_file(&f);

    let mut hasher = Md5Hasher::new();
    let mut bytes_read = 0u64;
    loop {
        let n = f
            .read(buf)
            .map_err(|e| FileIssueKind::IoError(format!("failed reading {}: {e}", path.display())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        bytes_read += n as u64;
    }

    let meta_after = f
        .metadata()
        .map_err(|e| FileIssueKind::IoError(format!("failed post-hash fstat on {}: {e}", path.display())))?;
    let snap_after = StatSnapshot::from_metadata(&meta_after);
    if snap_before != snap_after || bytes_read != snap_after.size {
        return Err(FileIssueKind::IoError(format!(
            "file {} changed concurrently while computing MD5",
            path.display()
        )));
    }
    if bytes_read != expected_size {
        return Err(FileIssueKind::SizeMismatch {
            expected: expected_size,
            actual: bytes_read,
        });
    }
    Ok((hasher.finalize_upper_hex(), snap_after))
}

pub fn compute_file_md5_upper(path: &Path, buf: &mut [u8]) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("failed opening {}: {e}", path.display()))?;
    advise_sequential_file(&f);
    let mut hasher = Md5Hasher::new();
    loop {
        let n = f
            .read(buf)
            .map_err(|e| format!("failed reading {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_upper_hex())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::StorageKind;

    #[test]
    fn fast_verify_skips_rehash_when_inode_size_mtime_match_and_catches_tampering() {
        let dir = PathBuf::from("/tmp/sharlayan-verify-unit");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("game")).unwrap();

        let p1 = dir.join("game/a.dat");
        let p2 = dir.join("game/b.dat");
        fs::write(&p1, b"alpha_payload_123").unwrap();
        fs::write(&p2, b"bravo_payload_456").unwrap();

        let manifest = vec![
            ManifestFileEntry {
                rel_path: r"game\a.dat".into(),
                size: 17,
                md5_upper: Md5Hasher::digest_upper_hex(b"alpha_payload_123"),
            },
            ManifestFileEntry {
                rel_path: r"game\b.dat".into(),
                size: 17,
                md5_upper: Md5Hasher::digest_upper_hex(b"bravo_payload_456"),
            },
        ];

        let sd_policy = IoSchedulePolicy::from_storage_kind(StorageKind::RemovableFlash, &dir, 8);
        let mut idx = VerifyIndex::default();

        // 1. Initial Fast run hashes both unindexed files
        let rep1 = verify_manifest_files(&dir, &manifest, VerifyMode::Fast, &sd_policy, &mut idx);
        assert!(rep1.is_clean());
        assert_eq!(rep1.hashed_files, 2);
        assert_eq!(rep1.matched_via_stat_cache, 0);

        // 2. Second Fast run hits stat cache for 100% of files -> 0 bytes hashed!
        let rep2 = verify_manifest_files(&dir, &manifest, VerifyMode::Fast, &sd_policy, &mut idx);
        assert!(rep2.is_clean());
        assert_eq!(rep2.hashed_files, 0);
        assert_eq!(rep2.matched_via_stat_cache, 2);
        assert_eq!(rep2.bytes_hashed, 0);

        // 3. Deep run forces full re-hash even with warm index
        let nvme_policy = IoSchedulePolicy::from_storage_kind(StorageKind::NvmeSsd, &dir, 4);
        let rep3 = verify_manifest_files(&dir, &manifest, VerifyMode::Deep, &nvme_policy, &mut idx);
        assert!(rep3.is_clean());
        assert_eq!(rep3.hashed_files, 2);

        // 4. Same-size tampering with restored `mtime` is STILL caught via `ctime` change!
        let orig_meta = fs::metadata(&p1).unwrap();
        {
            use std::fs::OpenOptions;
            use std::io::Write;
            // Sleep 5ms so kernel inode `ctime` advances on in-place overwrite
            std::thread::sleep(std::time::Duration::from_millis(10));
            let mut f = OpenOptions::new().write(true).open(&p1).unwrap();
            f.write_all(b"ALPHA_TAMPERED_99").unwrap(); // exact same 17 bytes & same inode!
        }
        unsafe {
            let c_p1 = std::ffi::CString::new(p1.to_str().unwrap()).unwrap();
            let times = [
                libc::timespec {
                    tv_sec: orig_meta.atime(),
                    tv_nsec: orig_meta.atime_nsec(),
                },
                libc::timespec {
                    tv_sec: orig_meta.mtime(),
                    tv_nsec: orig_meta.mtime_nsec(),
                },
            ];
            let _ = libc::utimensat(libc::AT_FDCWD, c_p1.as_ptr(), times.as_ptr(), 0);
        }
        let rep_same_sz =
            verify_manifest_files(&dir, &manifest, VerifyMode::Fast, &sd_policy, &mut idx);
        assert!(
            rep_same_sz.issues.iter().any(|i| i.rel_path == "game/a.dat"),
            "Fast verify with ctime must catch same-size + restored-mtime tampering!"
        );

        // 5. Size tampering is caught immediately
        fs::write(&p2, b"corrupted").unwrap();
        let rep4 = verify_manifest_files(&dir, &manifest, VerifyMode::Fast, &sd_policy, &mut idx);
        assert!(rep4.issues.iter().any(|i| i.rel_path == "game/b.dat"));

        // 6. Direct public API call rejects `..` / absolute paths without probing outside `client_root`
        let outside_file = dir.parent().unwrap().join(format!(
            "sharlayan-outside-probe-{}.txt",
            std::process::id()
        ));
        fs::write(&outside_file, b"SECRET_OUTSIDE").unwrap();
        let outside_name = outside_file.file_name().unwrap().to_str().unwrap();
        let unsafe_manifest = vec![
            ManifestFileEntry {
                rel_path: format!("../{outside_name}"),
                size: 14,
                md5_upper: Md5Hasher::digest_upper_hex(b"SECRET_OUTSIDE"),
            },
            ManifestFileEntry {
                rel_path: "/etc/passwd".into(),
                size: 0,
                md5_upper: "D41D8CD98F00B204E9800998ECF8427E".into(),
            },
        ];
        let rep_unsafe =
            verify_manifest_files(&dir, &unsafe_manifest, VerifyMode::Deep, &sd_policy, &mut idx);
        assert_eq!(rep_unsafe.issues.len(), 2);
        for iss in &rep_unsafe.issues {
            assert!(
                matches!(iss.kind, FileIssueKind::IoError(ref msg) if msg.contains("rejected unsafe")),
                "expected unsafe path rejection, got {:?}",
                iss.kind
            );
        }

        let _ = fs::remove_file(&outside_file);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_zero_ctime_entries_never_bypass_fast_verify_and_upgrade_on_rehash() {
        let dir = std::env::temp_dir().join(format!(
            "sharlayan-verify-ctime0-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("game")).unwrap();
        let fpath = dir.join("game/legacy.dat");
        fs::write(&fpath, b"GOOD_BYTES").unwrap();

        let good_md5 = Md5Hasher::digest_upper_hex(b"GOOD_BYTES");
        let manifest = vec![ManifestFileEntry {
            rel_path: "game/legacy.dat".into(),
            size: 10,
            md5_upper: good_md5.clone(),
        }];
        let policy = IoSchedulePolicy::from_storage_kind(
            crate::storage::StorageKind::NvmeSsd,
            &dir,
            2,
        );
        let mut idx = VerifyIndex::default();
        let rep0 = verify_manifest_files(&dir, &manifest, VerifyMode::Fast, &policy, &mut idx);
        assert!(rep0.is_clean());
        assert_eq!(rep0.hashed_files, 1);

        // Simulate legacy index entry with `ctime_sec = 0, ctime_nsec = 0` + same-size tampering with restored mtime!
        let orig_entry = idx.get_verified("game/legacy.dat").unwrap().clone();
        idx.test_clear_verified_ctime("game/legacy.dat");

        fs::write(&fpath, b"EVIL_BYTES").unwrap();
        unsafe {
            let c_p = std::ffi::CString::new(fpath.to_str().unwrap()).unwrap();
            let times = [
                libc::timespec {
                    tv_sec: orig_entry.mtime_sec,
                    tv_nsec: orig_entry.mtime_nsec,
                },
                libc::timespec {
                    tv_sec: orig_entry.mtime_sec,
                    tv_nsec: orig_entry.mtime_nsec,
                },
            ];
            let _ = libc::utimensat(libc::AT_FDCWD, c_p.as_ptr(), times.as_ptr(), 0);
        }

        let rep_legacy = verify_manifest_files(&dir, &manifest, VerifyMode::Fast, &policy, &mut idx);
        assert_eq!(
            rep_legacy.matched_via_stat_cache, 0,
            "ctime=0 entry must miss stat cache and force re-hash"
        );
        assert_eq!(rep_legacy.issues.len(), 1);
        assert!(idx.get_verified("game/legacy.dat").unwrap().ctime_sec != 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_index_merges_recent_unverified_enforces_mutual_exclusion_and_legacy_compat() {
        let dir = std::env::temp_dir().join(format!(
            "sharlayan-merged-verify-index-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("game")).unwrap();

        // 1. Legacy JSON compatibility (`{"version":1,"entries":{...}}` without `recent_unverified`)
        //    + load-time split-brain self-healing if a malformed file ever had a path in both maps!
        let legacy_json_path = dir.join("legacy-verify.json");
        fs::write(
            &legacy_json_path,
            r#"{"version":1,"entries":{"game/kept.dat":{"dev":1,"ino":2,"size":10,"mtime_sec":100,"mtime_nsec":0,"ctime_sec":100,"ctime_nsec":0,"md5_upper":"ABCD"}}}"#,
        )
        .unwrap();
        let legacy_idx = VerifyIndex::load_from(&legacy_json_path);
        assert!(legacy_idx.contains_verified("game/kept.dat"));
        assert!(legacy_idx.recent_unverified_is_empty());

        let split_json_path = dir.join("split-verify.json");
        fs::write(
            &split_json_path,
            r#"{"version":1,"entries":{"game/conflict.dat":{"dev":1,"ino":2,"size":10,"mtime_sec":100,"mtime_nsec":0,"ctime_sec":100,"ctime_nsec":0,"md5_upper":"ABCD"}},"recent_unverified":{"game/conflict.dat":{"rel_path":"game/conflict.dat","patched_at":1800000000,"to_v3":"0.0.0.20"}}}"#,
        )
        .unwrap();
        let healed_idx = VerifyIndex::load_from(&split_json_path);
        assert!(
            !healed_idx.contains_verified("game/conflict.dat"),
            "load_from must evict any recent_unverified path from verified entries"
        );
        assert!(healed_idx.has_recent_unverified("game/conflict.dat"));

        // 2. Test 30-day & 5-version automatic pruning + single-file atomic disk persistence
        let mut idx_prune = VerifyIndex::default();
        let t0 = 1_800_000_000u64;
        idx_prune.record_inplace_skip_md5(r"game\ancient.dat", t0, "0.0.0.20");
        assert!(idx_prune.has_recent_unverified("game/ancient.dat"));

        let base_recent = t0 + RECENT_UNVERIFIED_MAX_AGE_SECS + 100;
        // Insert 6 distinct recent versions (`0.0.0.25` ..= `0.0.0.30`) all within 30 days:
        // `ancient.dat` must drop by age, and `0.0.0.25` must drop by the 5-version cap!
        for step in 0..6u64 {
            let ver = format!("0.0.0.{}", 25 + step);
            let rel = format!("game/v{}.dat", 25 + step);
            idx_prune.record_inplace_skip_md5(&rel, base_recent + step * 60, &ver);
        }
        assert!(
            !idx_prune.has_recent_unverified("game/ancient.dat"),
            ">30d entry must be pruned"
        );
        assert!(
            !idx_prune.contains_verified("game/ancient.dat"),
            "pruned unverified entry must NEVER become trusted in entries"
        );
        assert!(
            !idx_prune.has_recent_unverified("game/v25.dat"),
            "6th-oldest version must be pruned beyond 5-version cap"
        );
        for kept in 26..=30 {
            assert!(
                idx_prune.has_recent_unverified(&format!("game/v{kept}.dat")),
                "recent version v{kept} within top 5 must be retained"
            );
        }
        assert_eq!(idx_prune.recent_unverified_len(), 5);

        let merged_file = dir.join("verify-merged.json");
        idx_prune.save_to(&merged_file).unwrap();
        let reloaded = VerifyIndex::load_from(&merged_file);
        assert_eq!(reloaded, idx_prune);

        // 3. Test strict mutual exclusion & Phase 1 targeted scan inside a single VerifyIndex
        let clean_untouched = dir.join("game/untouched.dat");
        let patched_ok = dir.join("game/patched_ok.dat");
        let patched_bad = dir.join("game/patched_bad.dat");
        fs::write(&clean_untouched, b"UNTOUCHED_CLEAN_DATA").unwrap();
        fs::write(&patched_ok, b"PATCHED_OK_V2_PAYLOAD").unwrap();
        fs::write(&patched_bad, b"PATCHED_CORRUPT_BYTES").unwrap();

        let manifest = vec![
            ManifestFileEntry {
                rel_path: "game/untouched.dat".into(),
                size: 20,
                md5_upper: Md5Hasher::digest_upper_hex(b"UNTOUCHED_CLEAN_DATA"),
            },
            ManifestFileEntry {
                rel_path: "game/patched_ok.dat".into(),
                size: 21,
                md5_upper: Md5Hasher::digest_upper_hex(b"PATCHED_OK_V2_PAYLOAD"),
            },
            ManifestFileEntry {
                rel_path: "game/patched_bad.dat".into(),
                size: 21,
                md5_upper: Md5Hasher::digest_upper_hex(b"PATCHED_EXPECTED_GOOD"),
            },
        ];

        let policy = IoSchedulePolicy::from_storage_kind(StorageKind::NvmeSsd, &dir, 2);
        let mut idx = VerifyIndex::default();
        // Pre-populate `patched_bad.dat` with a fake/stale "clean" MD5 matching `manifest`
        // AND current `stat()` metadata, then record an in-place modification — proving
        // `record_inplace_skip_md5` atomically evicts `entries` so Fast/Targeted verify never trusts `stat()`!
        idx.record_known_file(
            "game/untouched.dat",
            &clean_untouched,
            Md5Hasher::digest_upper_hex(b"UNTOUCHED_CLEAN_DATA"),
        );
        idx.record_known_file(
            "game/patched_bad.dat",
            &patched_bad,
            Md5Hasher::digest_upper_hex(b"PATCHED_EXPECTED_GOOD"),
        );
        assert!(idx.contains_verified("game/patched_bad.dat"));

        idx.record_inplace_skip_md5("game/patched_ok.dat", base_recent + 500, "0.0.0.31");
        idx.record_inplace_skip_md5("game/patched_bad.dat", base_recent + 500, "0.0.0.31");
        idx.record_inplace_skip_md5("game/deleted_obsolete.dat", base_recent + 500, "0.0.0.31");
        assert!(
            !idx.contains_verified("game/patched_bad.dat"),
            "record_inplace_skip_md5 must immediately evict verified fingerprint"
        );

        // Phase 1 Targeted Check: hashes ONLY the 2 manifest files in `recent_unverified` (skipping `untouched.dat`!),
        // promotes `patched_ok.dat` to `entries`, drops obsolete `deleted_obsolete.dat`, and retains `patched_bad.dat`!
        let p1_rep = verify_recent_unverified_manifest_files(&dir, &manifest, &policy, &mut idx);
        assert_eq!(
            p1_rep.total_files, 2,
            "Phase 1 must only check recent_unverified entries"
        );
        assert_eq!(p1_rep.hashed_files, 2);
        assert_eq!(p1_rep.issues.len(), 1);
        assert_eq!(p1_rep.issues[0].rel_path, "game/patched_bad.dat");
        assert!(
            !idx.has_recent_unverified("game/patched_ok.dat")
                && idx.contains_verified("game/patched_ok.dat"),
            "verified clean file must promote from recent_unverified into verified entries"
        );
        assert!(
            !idx.has_recent_unverified("game/deleted_obsolete.dat"),
            "obsolete non-manifest file must be pruned from recent_unverified"
        );
        assert!(
            idx.has_recent_unverified("game/patched_bad.dat")
                && !idx.contains_verified("game/patched_bad.dat"),
            "unrepaired damaged file must remain exclusively in recent_unverified until repaired"
        );

        // Fix `patched_bad.dat` on disk and run Fast verify against the single `VerifyIndex`:
        // `untouched.dat` & `patched_ok.dat` hit stat cache (2 hits), `patched_bad.dat` is hashed & promoted!
        fs::write(&patched_bad, b"PATCHED_EXPECTED_GOOD").unwrap();
        let fast_rep = verify_manifest_files(&dir, &manifest, VerifyMode::Fast, &policy, &mut idx);
        assert!(fast_rep.is_clean());
        assert_eq!(fast_rep.matched_via_stat_cache, 2);
        assert_eq!(fast_rep.hashed_files, 1);
        assert!(
            idx.recent_unverified_is_empty(),
            "recent_unverified must be completely empty once all files pass"
        );
        assert!(idx.contains_verified("game/patched_bad.dat"));

        let _ = fs::remove_dir_all(&dir);
    }
}
