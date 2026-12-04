//! File helpers (plan §8.7, ADR-0007): atomic writes that survive Windows sharing
//! violations, backups, and canonical paths.

use std::{
    io::{self, Write as _},
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rand::Rng as _;
use tempfile::NamedTempFile;

/// Retries after the first attempt.
pub const RETRIES: u32 = 5;

/// Why a file operation failed.
#[derive(Debug, thiserror::Error)]
pub enum FsError {
    /// The target stayed locked by another process through every retry.
    #[error("{}: file is in use by another program (antivirus/editor?) — retry ({attempts} attempts)", path.display())]
    Locked {
        /// The target.
        path: PathBuf,
        /// Attempts made.
        attempts: u32,
    },
    /// Any other I/O failure.
    #[error("{}: {source}", path.display())]
    Io {
        /// The file involved.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> FsError + '_ {
    move |source| FsError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// A transient lock: Windows `ERROR_SHARING_VIOLATION` (32) or `ERROR_ACCESS_DENIED` (5),
/// which antivirus scanners and editors cause while they hold the target open.
fn is_transient(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(32 | 5)) && cfg!(windows)
        || error.kind() == io::ErrorKind::PermissionDenied
}

/// Writes `bytes` to `path` atomically: a temp file in the same directory is written,
/// synced and renamed over the target. A transient lock is retried up to [`RETRIES`]
/// times with a random 10–30 ms pause.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), FsError> {
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut file = NamedTempFile::new_in(dir).map_err(io_err(path))?;
    file.write_all(bytes).map_err(io_err(path))?;
    file.as_file().sync_all().map_err(io_err(path))?;

    let mut attempts = 0;
    loop {
        attempts += 1;
        match file.persist(path) {
            Ok(_) => return Ok(()),
            Err(err) if is_transient(&err.error) && attempts <= RETRIES => {
                file = err.file;
                let pause = rand::rng().random_range(10..=30);
                thread::sleep(Duration::from_millis(pause));
            }
            Err(err) if is_transient(&err.error) => {
                return Err(FsError::Locked {
                    path: path.to_path_buf(),
                    attempts,
                });
            }
            Err(err) => return Err(io_err(path)(err.error)),
        }
    }
}

/// Copies `path` to `<file>.aircurtain.bak`, or, when that exists, to
/// `<file>.aircurtain.<YYYYMMDDHHMMSS>.bak` (UTC). Returns the backup path.
pub fn backup(path: &Path) -> Result<PathBuf, FsError> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".aircurtain.bak");
    let mut target = path.with_file_name(&name);
    if target.exists() {
        let mut stamped = path.file_name().unwrap_or_default().to_os_string();
        stamped.push(format!(".aircurtain.{}.bak", utc_stamp(SystemTime::now())));
        target = path.with_file_name(stamped);
    }
    std::fs::copy(path, &target).map_err(io_err(path))?;
    Ok(target)
}

/// The canonical form of `path` without the `\\?\` prefix on Windows, or `path` itself
/// when it can't be canonicalized (for example because it doesn't exist).
pub fn canonical(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// `YYYYMMDDHHMMSS` in UTC.
fn utc_stamp(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 → (year, month, day) in the proleptic Gregorian calendar
/// (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.lock.json");
        atomic_write(&path, b"first").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        atomic_write(&path, b"second, longer").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second, longer");
        let leftovers = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(leftovers, 1, "no temp files are left behind");
    }

    #[cfg(windows)]
    #[test]
    fn atomic_write_retries_on_sharing_violation() {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_SHARE_READ: u32 = 1;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.yaml");
        std::fs::write(&path, b"old").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ) // no FILE_SHARE_DELETE: renaming over it fails
            .open(&path)
            .unwrap();
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(40));
            drop(held);
        });
        atomic_write(&path, b"new").unwrap();
        release.join().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn atomic_write_reports_locked_after_retries() {
        use std::os::windows::fs::OpenOptionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("held.json");
        std::fs::write(&path, b"old").unwrap();
        let _held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let error = atomic_write(&path, b"new").unwrap_err();
        assert!(
            matches!(error, FsError::Locked { attempts, .. } if attempts == RETRIES + 1),
            "{error:?}"
        );
        assert!(error.to_string().contains("in use by another program"));
    }

    #[test]
    fn backup_creates_timestamped_when_exists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude_desktop_config.json");
        std::fs::write(&path, b"v1").unwrap();
        let first = backup(&path).unwrap();
        assert_eq!(
            first.file_name().unwrap(),
            "claude_desktop_config.json.aircurtain.bak"
        );
        std::fs::write(&path, b"v2").unwrap();
        let second = backup(&path).unwrap();
        let name = second.file_name().unwrap().to_string_lossy().into_owned();
        let stamp = name
            .strip_prefix("claude_desktop_config.json.aircurtain.")
            .and_then(|rest| rest.strip_suffix(".bak"))
            .unwrap();
        assert_eq!(stamp.len(), 14);
        assert!(stamp.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(std::fs::read(&first).unwrap(), b"v1");
        assert_eq!(std::fs::read(&second).unwrap(), b"v2");
    }

    #[test]
    fn utc_stamp_known_dates() {
        assert_eq!(utc_stamp(UNIX_EPOCH), "19700101000000");
        let leap = UNIX_EPOCH + Duration::from_secs(951_782_400 + 3_661); // 2000-02-29 01:01:01
        assert_eq!(utc_stamp(leap), "20000229010101");
        assert_eq!(civil_from_days(20_791), (2026, 12, 4));
    }

    #[test]
    fn canonical_falls_back_for_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope").join("x");
        assert_eq!(canonical(&missing), missing);
        let real = canonical(dir.path());
        assert!(!real.to_string_lossy().starts_with(r"\\?\"));
    }
}
