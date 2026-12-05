//! The JSON report: the [`RunReport`] itself, pretty-printed.

use std::io::{self, Write};

use super::{Reporter, RunReport};

/// Writes the report as JSON.
#[derive(Clone, Copy, Debug, Default)]
pub struct JsonReporter;

impl Reporter for JsonReporter {
    fn write(&self, report: &RunReport, out: &mut dyn Write) -> io::Result<()> {
        serde_json::to_writer_pretty(&mut *out, report)?;
        out.write_all(b"\n")
    }
}
