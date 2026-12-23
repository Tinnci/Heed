//! Content-addressed external blob store for large MIME sources and attachments.
//!
//! Keeps small objects inline in SQLite (avoiding small-file NTFS/backup overhead) while
//! placing large immutable blobs (`> inline_threshold`) under
//! `<profile>/blobs/<sha256[0..2]>/<sha256>` using atomic temp-write + `sync_all` + rename.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const DEFAULT_INLINE_THRESHOLD_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredBlob {
    Inline { sha256: String, byte_len: usize },
    External { sha256: String, byte_len: usize },
}

pub struct BlobStore {
    root: PathBuf,
    inline_threshold: usize,
}

impl BlobStore {
    pub fn new(profile_dir: &Path) -> Self {
        Self::with_threshold(profile_dir, DEFAULT_INLINE_THRESHOLD_BYTES)
    }

    pub fn with_threshold(profile_dir: &Path, inline_threshold: usize) -> Self {
        Self {
            root: profile_dir.join("blobs"),
            inline_threshold,
        }
    }

    pub fn sha256_hex(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    pub fn blob_path(&self, sha256: &str) -> io::Result<PathBuf> {
        if sha256.len() != 64
            || !sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid lowercase sha256 blob identifier",
            ));
        }
        Ok(self.root.join(&sha256[..2]).join(sha256))
    }

    /// Stores bytes externally when larger than `inline_threshold`; deduplicates by SHA-256.
    pub fn put(&self, bytes: &[u8]) -> io::Result<StoredBlob> {
        let sha256 = Self::sha256_hex(bytes);
        if bytes.len() <= self.inline_threshold {
            return Ok(StoredBlob::Inline {
                sha256,
                byte_len: bytes.len(),
            });
        }
        let target = self.blob_path(&sha256)?;
        if target.exists() {
            return Ok(StoredBlob::External {
                sha256,
                byte_len: bytes.len(),
            });
        }
        let shard = target
            .parent()
            .ok_or_else(|| io::Error::other("missing blob shard directory"))?;
        fs::create_dir_all(shard)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.root, fs::Permissions::from_mode(0o700))?;
            fs::set_permissions(shard, fs::Permissions::from_mode(0o700))?;
        }
        let temp_path = shard.join(format!(".{sha256}.{}.tmp", Uuid::new_v4().simple()));
        let write_result = (|| -> io::Result<()> {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&temp_path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp_path, &target)?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        write_result?;
        Ok(StoredBlob::External {
            sha256,
            byte_len: bytes.len(),
        })
    }

    /// Reads an external blob and verifies its SHA-256 digest before returning bytes.
    pub fn get(&self, sha256: &str) -> io::Result<Vec<u8>> {
        let path = self.blob_path(sha256)?;
        let bytes = fs::read(path)?;
        if Self::sha256_hex(&bytes) != sha256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "external blob checksum mismatch",
            ));
        }
        Ok(bytes)
    }

    pub fn delete_if_exists(&self, sha256: &str) -> io::Result<bool> {
        let path = self.blob_path(sha256)?;
        match fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_profile(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("heed-blob-{label}-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn small_blobs_stay_inline_without_creating_files() {
        let profile = temp_profile("inline");
        let store = BlobStore::with_threshold(&profile, 64);
        let result = store.put(b"small-payload").unwrap();
        assert!(matches!(result, StoredBlob::Inline { byte_len: 13, .. }));
        assert!(!profile.join("blobs").exists());
        fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn large_blobs_shard_deduplicate_verify_and_delete() {
        let profile = temp_profile("external");
        let store = BlobStore::with_threshold(&profile, 8);
        let data = b"large-attachment-payload-bytes";
        let first = store.put(data).unwrap();
        let StoredBlob::External { sha256, byte_len } = first else {
            panic!("expected external blob");
        };
        assert_eq!(byte_len, data.len());
        let expected_path = profile.join("blobs").join(&sha256[..2]).join(&sha256);
        assert!(expected_path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&expected_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Idempotent deduplication.
        let second = store.put(data).unwrap();
        assert_eq!(
            second,
            StoredBlob::External {
                sha256: sha256.clone(),
                byte_len: data.len()
            }
        );

        assert_eq!(store.get(&sha256).unwrap(), data);

        // Tampering is caught on read.
        fs::write(&expected_path, b"corrupted").unwrap();
        let err = store.get(&sha256).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        assert!(store.delete_if_exists(&sha256).unwrap());
        assert!(!store.delete_if_exists(&sha256).unwrap());
        fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn rejects_invalid_or_traversal_identifiers() {
        let profile = temp_profile("invalid");
        let store = BlobStore::new(&profile);
        for bad in ["../etc/passwd", "SHORT", &"A".repeat(64), &"g".repeat(64)] {
            assert_eq!(
                store.blob_path(bad).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        fs::remove_dir_all(profile).unwrap();
    }
}
