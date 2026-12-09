//! Dual-mode client integrity verifier:
//! - **Fast Mode (< 2s)**: Uses `(dev, ino, size, mtime_sec, mtime_nsec) -> md5` index so unchanged
//!   multi-gigabyte `.dat` files are validated via `stat()` in milliseconds without touching flash.
//! - **Deep Mode**: Streams full MD5 across all files using `IoSchedulePolicy` (`concurrency=1` on
//!   half-duplex MicroSD `mmcblk*`, multi-core parallel workers on NVMe SSD).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VerifyIndex {
    pub version: u32,
    pub entries: BTreeMap<String, CachedFileFingerprint>,
}

impl VerifyIndex {
    pub fn load_from(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or_else(|| Self {
                version: 1,
                entries: BTreeMap::new(),
            })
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
            fs::rename(&tmp, path)
                .map_err(|e| format!("failed committing verify index {}: {e}", path.display()))?;
            crate::patch::sync_parent_dir(path);
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }

    pub fn record_known_file(&mut self, rel_path: &str, full_path: &Path, md5_upper: String) {
        if let Ok(meta) = fs::metadata(full_path) {
            self.entries.insert(
                normalize_rel_path(rel_path),
                CachedFileFingerprint {
                    dev: meta.dev(),
                    ino: meta.ino(),
                    size: meta.len(),
                    mtime_sec: meta.mtime(),
                    mtime_nsec: meta.mtime_nsec(),
                    ctime_sec: meta.ctime(),
                    ctime_nsec: meta.ctime_nsec(),
                    md5_upper: md5_upper.to_ascii_uppercase(),
                },
            );
        }
    }
}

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
            if let Some(cached) = index.entries.get(&rel) {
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
                        index.entries.insert(
                            entry.rel_path.clone(),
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
                        if !actual_md5.eq_ignore_ascii_case(&entry.md5_upper) {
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
                        index.entries.insert(
                            entry.rel_path.clone(),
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
                        if !actual_md5.eq_ignore_ascii_case(&entry.md5_upper) {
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
        let orig_entry = idx.entries.get("game/legacy.dat").unwrap().clone();
        idx.entries.get_mut("game/legacy.dat").unwrap().ctime_sec = 0;
        idx.entries.get_mut("game/legacy.dat").unwrap().ctime_nsec = 0;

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
        assert!(idx.entries["game/legacy.dat"].ctime_sec != 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
