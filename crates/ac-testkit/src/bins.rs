//! Locating test binaries.

use std::{path::PathBuf, sync::OnceLock};

/// Path to the `ac-fixture` binary, built once per test process with escargot.
///
/// The first call runs `cargo build -p aircurtain-testkit --bin ac-fixture` (a no-op when
/// it's up to date) in the same profile as the calling test.
///
/// # Panics
/// Panics with cargo's error when the fixture can't be built; tests can't run without it.
pub fn fixture_bin() -> PathBuf {
    static FIXTURE: OnceLock<PathBuf> = OnceLock::new();
    FIXTURE
        .get_or_init(|| {
            let run = escargot::CargoBuild::new()
                .manifest_path(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
                .package("aircurtain-testkit")
                .bin("ac-fixture")
                .current_release()
                .run()
                .unwrap_or_else(|error| panic!("cannot build ac-fixture: {error}"));
            run.path().to_path_buf()
        })
        .clone()
}
