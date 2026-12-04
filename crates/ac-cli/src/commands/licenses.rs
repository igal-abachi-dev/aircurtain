//! `licenses` (plan §18.1): our license, then the third-party notices.

use std::io::Write as _;

use crate::{exit::ExitCode, exit::Outcome, output};

/// The project's license.
pub const LICENSE: &str = include_str!("../../../../LICENSE");
/// The notices (`cargo xtask notices`), or a placeholder (see build.rs).
pub const NOTICES: &str = include_str!(concat!(env!("OUT_DIR"), "/THIRD-PARTY-NOTICES.txt"));

/// Prints both.
pub fn run() -> Outcome {
    let mut out = output::out();
    let _ = writeln!(out, "{LICENSE}\n{NOTICES}");
    ExitCode::Ok.into()
}
