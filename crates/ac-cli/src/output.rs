//! The single place report commands write to stdout.

use std::io::Write;

/// stdout, for reports (`install`, `doctor`, `export`, `licenses`, …).
///
/// `wrap` and `proxy` must never call this: while they run, stdout is the MCP channel
/// (plan §4.1 rule 3). Everything else logs to stderr.
#[allow(clippy::disallowed_methods, clippy::print_stdout)]
pub fn out() -> impl Write {
    std::io::stdout()
}

/// Writes one line to [`out`]; a closed stdout (a pipe to `head`) is not an error.
pub fn line(text: impl AsRef<str>) {
    let mut out = out();
    let _ = writeln!(out, "{}", text.as_ref());
}

/// Whether report stdout is a terminal (for colour and layout decisions).
#[allow(clippy::disallowed_methods)]
pub fn is_terminal() -> bool {
    std::io::IsTerminal::is_terminal(&std::io::stdout())
}
