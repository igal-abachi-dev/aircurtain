//! Exit codes (plan §7.7).

/// How the process ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ExitCode {
    /// Success.
    Ok = 0,
    /// A gate or lock check failed (CI).
    GateOrLockFailure = 1,
    /// Bad usage or configuration (including a missing policy file).
    UsageOrConfig = 2,
    /// The upstream server could not be started or reached.
    Upstream = 3,
    /// Something broke inside aircurtain.
    Internal = 4,
}

impl ExitCode {
    /// The numeric code.
    pub fn code(self) -> u8 {
        self as u8
    }

    /// The variant for a numeric code from a lower layer (the supervisor returns the
    /// upstream's own exit code when it exited by itself).
    pub fn from_raw(code: u8) -> std::process::ExitCode {
        std::process::ExitCode::from(code)
    }
}

impl From<ExitCode> for std::process::ExitCode {
    fn from(code: ExitCode) -> Self {
        Self::from(code.code())
    }
}

/// A command's result: a known code, or a raw one passed through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// One of ours.
    Code(ExitCode),
    /// Passed through (the upstream server's own exit code).
    Raw(u8),
}

impl From<ExitCode> for Outcome {
    fn from(code: ExitCode) -> Self {
        Self::Code(code)
    }
}

impl From<Outcome> for std::process::ExitCode {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Code(code) => code.into(),
            Outcome::Raw(raw) => Self::from(raw),
        }
    }
}
