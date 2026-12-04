//! Logging (plan §4.1 rule 3, §5): stderr and an optional rolling file, never stdout.

use std::{io::IsTerminal as _, io::Write as _, path::Path};

use tracing_appender::{non_blocking::WorkerGuard, rolling};
use tracing_subscriber::{
    EnvFilter, Layer as _, fmt, layer::SubscriberExt as _, util::SubscriberInitExt as _,
};

use crate::{cli::GlobalArgs, paths};

/// The level filter variable (`AC_LOG=debug`, `AC_LOG=ac_proxy=trace`).
pub const LOG_ENV: &str = "AC_LOG";
/// Set to `1` to also log into `<data dir>/logs/`.
pub const LOG_FILE_ENV: &str = "AC_LOG_FILE";
/// Rolled log files kept.
pub const KEEP_FILES: usize = 7;

/// Keeps the file writer flushing until dropped (at exit).
#[derive(Debug)]
pub struct LogGuard(#[allow(dead_code)] Option<WorkerGuard>);

fn filter(verbose: u8) -> EnvFilter {
    match verbose {
        0 => EnvFilter::try_from_env(LOG_ENV).unwrap_or_else(|_| EnvFilter::new("info")),
        1 => EnvFilter::new("debug"),
        _ => EnvFilter::new("trace"),
    }
}

fn file_writer(
    dir: &Path,
    prefix: &str,
) -> Option<(tracing_appender::non_blocking::NonBlocking, WorkerGuard)> {
    let appender = rolling::Builder::new()
        .rotation(rolling::Rotation::DAILY)
        .filename_prefix(prefix)
        .max_log_files(KEEP_FILES)
        .build(dir)
        .ok()?;
    Some(tracing_appender::non_blocking(appender))
}

/// Installs the subscriber: compact lines on stderr (ANSI only on a terminal), plus a
/// daily-rolled file for `--log-file PATH` or `AC_LOG_FILE=1`.
pub fn init(global: &GlobalArgs) -> LogGuard {
    let stderr = fmt::layer()
        .compact()
        .with_target(false)
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .with_filter(filter(global.verbose));
    let file_target = match &global.log_file {
        Some(path) => Some((
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map_or_else(|| Path::new(".").to_path_buf(), Path::to_path_buf),
            path.file_name().map_or_else(
                || "aircurtain.log".to_owned(),
                |n| n.to_string_lossy().into_owned(),
            ),
        )),
        None if std::env::var_os(LOG_FILE_ENV).is_some_and(|v| v == "1") => {
            Some((paths::logs_dir(), "aircurtain.log".to_owned()))
        }
        None => None,
    };
    let (file, guard) = match file_target.and_then(|(dir, prefix)| file_writer(&dir, &prefix)) {
        Some((writer, guard)) => (
            Some(
                fmt::layer()
                    .with_ansi(false)
                    .with_writer(writer)
                    .with_filter(filter(global.verbose.max(1))),
            ),
            Some(guard),
        ),
        None => (None, None),
    };
    let _ = tracing_subscriber::registry()
        .with(stderr)
        .with(file)
        .try_init();
    LogGuard(guard)
}

/// Logs a panic with its location, then prints a one-line hint to stderr. Never stdout.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "unknown location".into());
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "panic".into());
        tracing::error!(%location, "panic: {message}");
        let _ = writeln!(
            std::io::stderr(),
            "aircurtain: internal error ({message} at {location}); this is a bug, please report it with the log above"
        );
    }));
}

/// Writes one `aircurtain: …` line to stderr (user-facing status, independent of the
/// log level).
pub fn say(message: impl AsRef<str>) {
    let _ = writeln!(std::io::stderr(), "aircurtain: {}", message.as_ref());
}
