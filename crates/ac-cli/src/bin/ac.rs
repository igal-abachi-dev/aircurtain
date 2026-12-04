//! `ac`: the short name (plan §2). Runs the `aircurtain` binary next to it with the same
//! arguments and inherited stdio, and exits with its code. Std only, to stay tiny.
#![forbid(unsafe_code)]

use std::{
    env,
    io::Write as _,
    process::{Command, ExitCode},
};

fn main() -> ExitCode {
    let target = env::current_exe().ok().and_then(|exe| {
        let dir = exe.parent()?.to_path_buf();
        let name = format!("aircurtain{}", env::consts::EXE_SUFFIX);
        let path = dir.join(name);
        path.is_file().then_some(path)
    });
    let Some(target) = target else {
        let _ = writeln!(std::io::stderr(), "aircurtain binary not found next to ac");
        return ExitCode::from(4);
    };
    // The launcher's whole job is to start the real binary; it is not an upstream server,
    // so the ProcessTree rule (clippy.toml) doesn't apply.
    #[allow(clippy::disallowed_methods)]
    let status = Command::new(target).args(env::args_os().skip(1)).status();
    match status {
        Ok(status) => ExitCode::from(
            status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(4),
        ),
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "ac: cannot start aircurtain: {error}");
            ExitCode::from(4)
        }
    }
}
