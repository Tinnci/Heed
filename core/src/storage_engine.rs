//! Three-tier storage coordinator unifying:
//! 1. Authoritative fact database (`heed.db`)
//! 2. Content-addressed external blob store (`<profile>/blobs/<hh>/<sha256>`)
//! 3. Disposable derived index database (`<profile>/index.db`)
//!
//! Provides profile storage accounting and safe orphan-blob garbage collection
//! strictly bounded by the set of SHA-256 digests referenced by `heed.db`.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::blob_store::{BlobStore, DEFAULT_INLINE_THRESHOLD_BYTES};
use crate::index_db::IndexDatabase;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageUsage {
    pub fact_db_bytes: u64,
    pub index_db_bytes: u64,
    pub external_blob_bytes: u64,
    pub external_blob_count: usize,
}

impl StorageUsage {
    pub fn total_bytes(&self) -> u64 {
        self.fact_db_bytes + self.index_db_bytes + self.external_blob_bytes
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobSweepReport {
    pub deleted_count: usize,
    pub reclaimed_bytes: u64,
    pub retained_count: usize,
    pub skipped_entries: usize,
}

pub struct StorageLayout {
    profile_dir: PathBuf,
    blobs: BlobStore,
}

impl StorageLayout {
    pub fn new(profile_dir: &Path) -> Self {
        Self::with_inline_threshold(profile_dir, DEFAULT_INLINE_THRESHOLD_BYTES)
    }

    pub fn with_inline_threshold(profile_dir: &Path, threshold: usize) -> Self {
        Self {
            profile_dir: profile_dir.to_path_buf(),
            blobs: BlobStore::with_threshold(profile_dir, threshold),
        }
    }

    pub fn fact_db_path(&self) -> PathBuf {
        self.profile_dir.join("heed.db")
    }

    pub fn blobs(&self) -> &BlobStore {
        &self.blobs
    }

    pub fn open_index(&self) -> Result<IndexDatabase, Box<dyn std::error::Error>> {
        IndexDatabase::open(&self.profile_dir)
    }

    pub fn reset_index(&self) -> Result<IndexDatabase, Box<dyn std::error::Error>> {
        IndexDatabase::reset(&self.profile_dir)
    }

    /// Computes logical file sizes across all three storage tiers.
    pub fn usage(&self) -> io::Result<StorageUsage> {
        Self::usage_for_db(&self.fact_db_path())
    }

    /// Computes logical file sizes for an arbitrary database path and its sibling
    /// `blobs/` directory and `index.db` without creating any directories or files.
    pub fn usage_for_db(db_path: &Path) -> io::Result<StorageUsage> {
        let profile_dir = db_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let fact_db_bytes = file_len_or_zero(db_path)?;
        let index_db_bytes = file_len_or_zero(&IndexDatabase::index_path(profile_dir))?;
        let (external_blob_count, external_blob_bytes) = scan_blob_dir(&profile_dir.join("blobs"))?;
        Ok(StorageUsage {
            fact_db_bytes,
            index_db_bytes,
            external_blob_bytes,
            external_blob_count,
        })
    }

    /// Deletes only external blob files whose SHA-256 name is absent from `referenced`.
    /// When `dry_run` is true, reports the reclaimable count and bytes without deleting.
    /// Non-blob entries (such as in-flight `.tmp` files) are skipped and never deleted.
    pub fn sweep_orphan_blobs(
        &self,
        referenced: &HashSet<String>,
        dry_run: bool,
    ) -> io::Result<BlobSweepReport> {
        let blobs_root = self.profile_dir.join("blobs");
        let mut report = BlobSweepReport {
            deleted_count: 0,
            reclaimed_bytes: 0,
            retained_count: 0,
            skipped_entries: 0,
        };
        if !blobs_root.exists() {
            return Ok(report);
        }
        for shard_entry in fs::read_dir(&blobs_root)? {
            let shard_entry = shard_entry?;
            let shard_path = shard_entry.path();
            if !shard_path.is_dir() {
                report.skipped_entries += 1;
                continue;
            }
            for item in fs::read_dir(&shard_path)? {
                let item = item?;
                let path = item.path();
                if !path.is_file() {
                    report.skipped_entries += 1;
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    report.skipped_entries += 1;
                    continue;
                };
                if !is_sha256_hex(name) {
                    report.skipped_entries += 1;
                    continue;
                }
                if referenced.contains(name) {
                    report.retained_count += 1;
                } else {
                    let len = item.metadata()?.len();
                    if !dry_run {
                        fs::remove_file(&path)?;
                    }
                    report.deleted_count += 1;
                    report.reclaimed_bytes += len;
                }
            }
        }
        Ok(report)
    }
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn file_len_or_zero(path: &Path) -> io::Result<u64> {
    match fs::metadata(path) {
        Ok(meta) => Ok(meta.len()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}

fn scan_blob_dir(root: &Path) -> io::Result<(usize, u64)> {
    if !root.exists() {
        return Ok((0, 0));
    }
    let mut count = 0usize;
    let mut bytes = 0u64;
    for shard_entry in fs::read_dir(root)? {
        let shard_path = shard_entry?.path();
        if !shard_path.is_dir() {
            continue;
        }
        for item in fs::read_dir(&shard_path)? {
            let item = item?;
            let path = item.path();
            if path.is_file()
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
                && is_sha256_hex(name)
            {
                count += 1;
                bytes += item.metadata()?.len();
            }
        }
    }
    Ok((count, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blob_store::StoredBlob;
    use uuid::Uuid;

    #[test]
    fn usage_and_sweep_only_reclaim_unreferenced_external_blobs() {
        let profile = std::env::temp_dir().join(format!("heed-storage-{}", Uuid::new_v4()));
        fs::create_dir_all(&profile).unwrap();
        let layout = StorageLayout::with_inline_threshold(&profile, 4);

        let StoredBlob::External {
            sha256: keep_id, ..
        } = layout.blobs().put(b"keep-me-payload").unwrap()
        else {
            panic!("expected external keep blob");
        };
        let StoredBlob::External {
            sha256: drop_id,
            byte_len: drop_len,
        } = layout.blobs().put(b"orphan-payload-bytes").unwrap()
        else {
            panic!("expected external orphan blob");
        };

        // Leave an unrelated temp file; sweep must skip it rather than delete an in-flight write.
        let shard = profile.join("blobs").join(&keep_id[..2]);
        let inflight_tmp = shard.join(".inflight.tmp");
        fs::write(&inflight_tmp, b"partial").unwrap();

        let before = layout.usage().unwrap();
        assert_eq!(before.external_blob_count, 2);

        let referenced = HashSet::from([keep_id.clone()]);
        let dry_report = layout.sweep_orphan_blobs(&referenced, true).unwrap();
        assert_eq!(
            dry_report,
            BlobSweepReport {
                deleted_count: 1,
                reclaimed_bytes: drop_len as u64,
                retained_count: 1,
                skipped_entries: 1,
            }
        );
        assert!(layout.blobs().get(&drop_id).is_ok());

        let report = layout.sweep_orphan_blobs(&referenced, false).unwrap();
        assert_eq!(
            report,
            BlobSweepReport {
                deleted_count: 1,
                reclaimed_bytes: drop_len as u64,
                retained_count: 1,
                skipped_entries: 1,
            }
        );
        assert!(inflight_tmp.exists());
        assert!(layout.blobs().get(&keep_id).is_ok());
        assert!(layout.blobs().get(&drop_id).is_err());

        let after = layout.usage().unwrap();
        assert_eq!(after.external_blob_count, 1);
        fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn usage_for_db_is_read_only_when_optional_tiers_do_not_exist() {
        let profile = std::env::temp_dir().join(format!("heed-storage-ro-{}", Uuid::new_v4()));
        fs::create_dir_all(&profile).unwrap();
        let db_path = profile.join("custom.sqlite");
        fs::write(&db_path, b"sqlite-bytes").unwrap();

        let usage = StorageLayout::usage_for_db(&db_path).unwrap();
        assert_eq!(usage.fact_db_bytes, 12);
        assert_eq!(usage.index_db_bytes, 0);
        assert_eq!(usage.external_blob_bytes, 0);
        assert_eq!(usage.external_blob_count, 0);
        assert!(!profile.join("blobs").exists());
        assert!(!profile.join("index.db").exists());
        fs::remove_dir_all(profile).unwrap();
    }
}
