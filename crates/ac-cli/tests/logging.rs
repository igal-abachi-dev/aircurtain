//! Logs never touch stdout.

mod support;

use support::{Sandbox, stderr};

#[test]
fn logs_go_to_stderr_not_stdout() {
    let sandbox = Sandbox::new();
    let db = sandbox.path("traces.db");
    // `wrap` with a missing server: logs, status lines and the error, all on stderr.
    let output = sandbox.run(&[
        "-vv",
        "--db",
        db.to_str().unwrap(),
        "wrap",
        "--headless",
        "--",
        "definitely-not-a-real-server-binary",
    ]);
    assert_eq!(output.status.code(), Some(3), "{}", stderr(&output));
    assert!(
        output.stdout.is_empty(),
        "stdout: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    let err = stderr(&output);
    assert!(err.contains("dev mode"), "{err}");
    assert!(err.contains("cannot start the MCP server"), "{err}");
}

#[test]
fn log_file_flag_writes_a_file() {
    let sandbox = Sandbox::new();
    let log = sandbox.path("logs/run.log");
    let output = sandbox.run(&[
        "--log-file",
        log.to_str().unwrap(),
        "export",
        "--session",
        "nope",
        "--db",
        sandbox.path("t.db").to_str().unwrap(),
    ]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let files: Vec<_> = std::fs::read_dir(sandbox.path("logs")).unwrap().collect();
    assert!(!files.is_empty(), "a rolled log file exists");
}
