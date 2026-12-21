//! Spool for uploads on their way into a volume. The helper reads
//! `<dir>/<number>.bin`; each file is deleted when its request ends,
//! also when the browser goes away in the middle.

use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::io::AsyncWriteExt;
use tokio::sync::{Semaphore, SemaphorePermit};

use crate::{ApiError, ApiResult};

/// Uploads at the same time; bounds the disk space the spool can take.
const PARALLEL: usize = 2;

pub(crate) struct Uploads {
    dir: PathBuf,
    next: AtomicU64,
    slots: Semaphore,
}

/// One file in the spool.
pub(crate) struct Upload<'a> {
    pub(crate) number: u64,
    path: PathBuf,
    file: tokio::fs::File,
    written: u64,
    _slot: SemaphorePermit<'a>,
}

impl Drop for Upload<'_> {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn io(e: std::io::Error) -> ApiError {
    if e.kind() == std::io::ErrorKind::StorageFull {
        return ApiError::Conflict("the server's disk is full".into());
    }
    ApiError::Internal(format!("upload spool: {e}"))
}

impl Uploads {
    /// Creates the directory and removes what an earlier run left in it.
    pub(crate) fn open(dir: PathBuf) -> std::io::Result<Self> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "bin") {
                std::fs::remove_file(path)?;
            }
        }
        Ok(Self {
            dir,
            next: AtomicU64::new(1),
            slots: Semaphore::new(PARALLEL),
        })
    }

    pub(crate) async fn begin(&self) -> ApiResult<Upload<'_>> {
        let slot = self.slots.try_acquire().map_err(|_| {
            ApiError::Conflict("other uploads are still running; try again in a moment".into())
        })?;
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let path = self.dir.join(format!("{number}.bin"));
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .await
            .map_err(io)?;
        Ok(Upload {
            number,
            path,
            file,
            written: 0,
            _slot: slot,
        })
    }
}

impl Upload<'_> {
    pub(crate) async fn write(&mut self, bytes: &[u8]) -> ApiResult<()> {
        self.written += u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        if self.written > kh_protocol::WriteFile::MAX_BYTES {
            return Err(too_large());
        }
        self.file.write_all(bytes).await.map_err(io)
    }

    /// Must run before the helper reads the file: Tokio writes in the
    /// background and reports errors late.
    pub(crate) async fn finish(&mut self) -> ApiResult<()> {
        self.file.flush().await.map_err(io)
    }
}

pub(crate) fn too_large() -> ApiError {
    ApiError::bad(format!(
        "files can be at most {} MiB",
        kh_protocol::WriteFile::MAX_BYTES / (1024 * 1024)
    ))
}
