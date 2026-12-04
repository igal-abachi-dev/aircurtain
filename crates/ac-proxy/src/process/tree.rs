//! `ProcessTree` (plan §8.7, ADR-0001): the upstream server and every process it starts,
//! killed together.
//!
//! - **Windows:** `CreationFlags(CREATE_NO_WINDOW)` + `KillOnDrop` + `JobObject` (in that
//!   order, ADR-0001). The job is created with `KILL_ON_JOB_CLOSE`, so the tree dies with
//!   us even if we are killed.
//! - **Unix:** `ProcessGroup::leader()` + `KillOnDrop`; shutdown signals the group.

use std::{process::Stdio, time::Duration};

use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};

use super::resolve::ResolvedCommand;

/// `CREATE_NO_WINDOW`: no console window flashes for a console child of a GUI host.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The default shutdown grace (plan §8.5).
pub const DEFAULT_GRACE: Duration = Duration::from_secs(3);
/// How long to wait for a killed tree to be reaped.
const REAP_TIMEOUT: Duration = Duration::from_secs(5);

/// Why spawning failed.
#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    /// The OS refused.
    #[error("cannot start `{program}`: {source}")]
    Spawn {
        /// The program.
        program: String,
        /// The I/O error.
        source: std::io::Error,
    },
    /// A pipe wasn't created.
    #[error("the child's {0} pipe is missing")]
    MissingPipe(&'static str),
}

/// The child's pipes.
#[derive(Debug)]
pub struct ChildStdio {
    /// Its stdin. Dropping it closes the child's stdin.
    pub stdin: ChildStdin,
    /// Its stdout.
    pub stdout: ChildStdout,
    /// Its stderr.
    pub stderr: ChildStderr,
}

/// How the child ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExitInfo {
    /// The exit code; `None` when killed by a signal or when it couldn't be read.
    pub code: Option<i32>,
    /// We killed it.
    pub killed: bool,
}

/// The upstream process tree. Dropping it kills the whole tree.
#[derive(Debug)]
pub struct ProcessTree {
    child: Box<dyn ChildWrapper>,
    pid: Option<u32>,
}

impl ProcessTree {
    /// The wrapped command, before spawning (exposed so tests can check the wrappers).
    ///
    /// One of the allowed process-spawn sites: every upstream server starts here.
    #[allow(
        clippy::disallowed_methods,
        reason = "the single upstream spawn site (plan §8.7)"
    )]
    pub fn command(cmd: &ResolvedCommand) -> CommandWrap {
        let mut command = CommandWrap::with_new(&cmd.program, |command| {
            command
                .args(&cmd.args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            for (key, value) in &cmd.env {
                command.env(key, value);
            }
            if let Some(cwd) = &cmd.cwd {
                command.current_dir(cwd);
            }
        });
        #[cfg(windows)]
        {
            use process_wrap::tokio::{CreationFlags, JobObject};
            command
                .wrap(CreationFlags(CREATE_NO_WINDOW))
                .wrap(KillOnDrop)
                .wrap(JobObject);
        }
        #[cfg(unix)]
        {
            use process_wrap::tokio::ProcessGroup;
            command.wrap(ProcessGroup::leader()).wrap(KillOnDrop);
        }
        #[cfg(not(any(windows, unix)))]
        {
            command.wrap(KillOnDrop);
        }
        command
    }

    /// Spawns the tree with piped stdio.
    pub fn spawn(cmd: &ResolvedCommand) -> Result<(Self, ChildStdio), SpawnError> {
        let mut child = Self::command(cmd)
            .spawn()
            .map_err(|source| SpawnError::Spawn {
                program: cmd.program.display().to_string(),
                source,
            })?;
        let stdin = child
            .stdin()
            .take()
            .ok_or(SpawnError::MissingPipe("stdin"))?;
        let stdout = child
            .stdout()
            .take()
            .ok_or(SpawnError::MissingPipe("stdout"))?;
        let stderr = child
            .stderr()
            .take()
            .ok_or(SpawnError::MissingPipe("stderr"))?;
        let pid = child.id();
        Ok((
            Self { child, pid },
            ChildStdio {
                stdin,
                stdout,
                stderr,
            },
        ))
    }

    /// The leader's process id.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Waits for the child (and, on Windows, its whole job) to exit by itself.
    pub async fn wait(&mut self) -> ExitInfo {
        match self.child.wait().await {
            Ok(status) => ExitInfo {
                code: status.code(),
                killed: false,
            },
            Err(_) => ExitInfo::default(),
        }
    }

    /// Graceful shutdown (plan §8.5): the child's stdin must already be closed (the up
    /// writer owns it and drops it when its channel closes). Waits up to `grace` for the
    /// child to exit, then kills the tree: Job terminate on Windows; SIGTERM to the group,
    /// 1 s, then SIGKILL on Unix.
    pub async fn shutdown(mut self, grace: Duration) -> ExitInfo {
        // If the caller still left a stdin with the wrapper, close it now.
        drop(self.child.stdin().take());
        if let Ok(info) = tokio::time::timeout(grace, self.wait()).await {
            return info;
        }
        #[cfg(unix)]
        {
            const SIGTERM: i32 = 15;
            if self.child.signal(SIGTERM).is_ok()
                && let Ok(info) = tokio::time::timeout(Duration::from_secs(1), self.wait()).await
            {
                return ExitInfo {
                    killed: true,
                    ..info
                };
            }
        }
        self.kill().await
    }

    /// Kills the whole tree now and reaps it.
    pub async fn kill(&mut self) -> ExitInfo {
        let _ = self.child.start_kill();
        let code = match tokio::time::timeout(REAP_TIMEOUT, self.child.wait()).await {
            Ok(Ok(status)) => status.code(),
            _ => None,
        };
        ExitInfo { code, killed: true }
    }
}
