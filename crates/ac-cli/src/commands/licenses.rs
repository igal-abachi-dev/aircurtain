//! `licenses` (plan §18.1): our license, then the third-party notices of the Rust crates
//! and of the embedded UI.

use std::io::Write as _;

use crate::{exit::ExitCode, exit::Outcome, output};

/// The project's license.
pub const LICENSE: &str = include_str!("../../../../LICENSE");
/// The notices (`cargo xtask notices`), or a placeholder (see build.rs).
pub const NOTICES: &str = include_str!(concat!(env!("OUT_DIR"), "/THIRD-PARTY-NOTICES.txt"));

/// Prints all three (the UI's only when the binary embeds a UI build).
pub fn run() -> Outcome {
    let mut out = output::out();
    let _ = writeln!(out, "{LICENSE}\n{NOTICES}");
    if let Some(ui) = ac_api::assets::ui_notices() {
        let _ = writeln!(out, "\n{ui}");
    }
    ExitCode::Ok.into()
}
