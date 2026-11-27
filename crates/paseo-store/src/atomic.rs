//! Atomic file writes.
//!
//! The guarantee is the same as the TypeScript daemon: write a temporary file in the destination
//! directory, flush it, then rename over the target. A reader either sees the old bytes or the
//! new bytes, never a mixture.
//!
//! Windows makes this harder than POSIX. Antivirus scanners and the search indexer hold handles
//! during rename, which surfaces as `EPERM`, `EACCES` or `EBUSY`. Those are retried with a
//! 10→100 ms doubling backoff inside a one-second budget before giving up.

use std::fs;
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

/// Total time spent retrying a rename.
const RENAME_BUDGET: Duration = Duration::from_secs(1);

/// First retry delay.
const RENAME_INITIAL_DELAY: Duration = Duration::from_millis(10);

/// Retry ceiling.
const RENAME_MAX_DELAY: Duration = Duration::from_millis(100);

/// Writes bytes to `path` atomically.
///
/// # Errors
/// Fails when the temporary file cannot be created or the rename never succeeds.
pub fn write_file_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination has no parent directory",
        )
    })?;
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination has no file name"))?
        .to_string_lossy()
        .into_owned();

    let temp = parent.join(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));

    // Write and flush before the rename, so a crash cannot leave a short file under the target
    // name.
    {
        use std::io::Write as _;
        let mut handle = fs::File::create(&temp)?;
        handle.write_all(bytes)?;
        handle.sync_all()?;
    }

    match rename_with_retry(&temp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&temp);
            Err(error)
        }
    }
}

/// Serializes a value and writes it atomically.
///
/// # Errors
/// Fails on serialization failure or on any write failure.
pub fn write_json_atomic<T: serde::Serialize + ?Sized>(path: &Path, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    write_file_atomic(path, &bytes)
}

fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let deadline = Instant::now() + RENAME_BUDGET;
    let mut delay = RENAME_INITIAL_DELAY;

    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(error) if is_retryable(&error) && Instant::now() < deadline => {
                thread::sleep(delay);
                delay = (delay * 2).min(RENAME_MAX_DELAY);
            }
            Err(error) => return Err(error),
        }
    }
}

fn is_retryable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::AlreadyExists
    ) || matches!(error.raw_os_error(), Some(32 | 33 | 5))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("paseo-atomic-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_replaces_existing_content_completely() {
        let dir = scratch();
        let path = dir.join("config.json");
        write_file_atomic(&path, b"{\"a\":1}").unwrap();
        write_file_atomic(&path, b"{\"b\":2}").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"b\":2}");
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            1,
            "no temp files left behind"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn write_creates_missing_directories() {
        let dir = scratch();
        let path = dir.join("nested").join("deep").join("file.json");
        write_file_atomic(&path, b"{}").unwrap();
        assert!(path.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
