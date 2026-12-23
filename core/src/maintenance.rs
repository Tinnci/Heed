//! Consistent profile snapshots without holding the owner's database mutex.
//! A plan is issued only by an owned Database; it contains no caller-selected output path.
use crate::{application::Result, error::CoreError};
use rusqlite::{Connection, OpenFlags};
use std::{
    fs::{self, OpenOptions},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use uuid::Uuid;
pub const BACKUP_WALL_TIME: Duration = Duration::from_secs(60);
pub struct ProfileBackup {
    source: PathBuf,
}
impl ProfileBackup {
    pub(crate) fn new(source: PathBuf) -> Self {
        Self { source }
    }
    pub fn run(self, timeout: Duration) -> Result<PathBuf> {
        let started = Instant::now();
        if timeout.is_zero() {
            return Err(CoreError::TaskTimeout.into());
        }
        let result = self.run_inner(started, timeout);
        result.map_err(crate::local_application::storage_error)
    }
    fn run_inner(self, started: Instant, timeout: Duration) -> Result<PathBuf> {
        let source = Connection::open_with_flags(
            &self.source,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        source.busy_timeout(timeout.min(Duration::from_secs(3)))?;
        source.progress_handler(1000, Some(move || started.elapsed() >= timeout))?;
        let directory = self
            .source
            .parent()
            .ok_or(CoreError::LocalIoFailed)?
            .join("backups");
        make_directory(&directory)?;
        let name = format!("heed-{}", Uuid::new_v4());
        let partial = directory.join(format!("{name}.db.part"));
        let destination = directory.join(format!("{name}.db"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let guard = PartialFile {
            path: partial.clone(),
            file: Some(options.open(&partial)?),
        };
        let copied = source.execute(
            "VACUUM INTO ?1",
            [partial.to_str().ok_or(CoreError::LocalIoFailed)?],
        );
        if started.elapsed() >= timeout {
            return Err(CoreError::TaskTimeout.into());
        }
        copied?;
        guard
            .file
            .as_ref()
            .ok_or(CoreError::LocalIoFailed)?
            .sync_all()?;
        // Refuse an existing destination and publish only a completed, synced inode.
        fs::hard_link(&partial, &destination)?;
        drop(guard);
        Ok(destination)
    }
}
struct PartialFile {
    path: PathBuf,
    file: Option<fs::File>,
}
impl Drop for PartialFile {
    fn drop(&mut self) {
        // Windows also requires the reserved handle to close before unlinking.
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}
fn make_directory(path: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => Ok(()),
        Err(e) => Err(e),
    }
}
