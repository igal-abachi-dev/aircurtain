use process_wrap::tokio::{CommandWrap, CreationFlags, JobObject, KillOnDrop};
use std::{
    io,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SERVER: &str = "@modelcontextprotocol/server-everything";
const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"aircurtain-spike","version":"0.0.0"}}}"#;

#[tokio::main(flavor = "current_thread")]
pub(crate) async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mode = args
        .next()
        .ok_or("usage: process-spike <probe|parent> <npm project>")?;
    let directory = std::path::absolute(args.next().ok_or("provide the local npm project")?)?;
    let modules = directory.join("node_modules");
    let shim = modules.join(".bin").join("npx.cmd");
    let npx = modules.join("npm").join("bin").join("npx-cli.js");
    let node = which::which("node.exe")?;
    if mode == "probe" {
        for arguments in [
            vec![r#"{"a":"b c"}"#, "https://x/?a=1&b=2"],
            vec![r#"{"a":"b c"}"#],
            vec!["https://x/?a=1&b=2"],
        ] {
            match Command::new(&shim)
                .current_dir(&directory)
                .args(["--offline"])
                .args(&arguments)
                .stdin(Stdio::null())
                .output()
            {
                Ok(output) => {
                    println!("std spawn {arguments:?}: spawned, status={}", output.status)
                }
                Err(error) => println!(
                    "std spawn {arguments:?}: kind={:?} os={:?} {error}",
                    error.kind(),
                    error.raw_os_error()
                ),
            }
        }
        initialize(&shim, None, &directory, false).await?;
        initialize(&node, Some(&npx), &directory, false).await?;
    } else if mode == "parent" {
        initialize(&node, Some(&npx), &directory, true).await?;
    } else {
        return Err(format!("unknown spike mode {mode}").into());
    }
    Ok(())
}

async fn initialize(
    executable: &Path,
    entry: Option<&Path>,
    directory: &Path,
    keep_alive: bool,
) -> io::Result<()> {
    let mut command = CommandWrap::with_new(executable, |command| {
        if let Some(script) = entry {
            command.arg(script);
        }
        command
            .current_dir(directory)
            .args(["--offline", "-y", SERVER])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
    });
    command
        .wrap(CreationFlags(CREATE_NO_WINDOW))
        .wrap(KillOnDrop)
        .wrap(JobObject);
    let mut child = command.spawn()?;
    let mut input = child
        .stdin()
        .take()
        .ok_or_else(|| io::Error::other("missing stdin"))?;
    let mut output = BufReader::new(
        child
            .stdout()
            .take()
            .ok_or_else(|| io::Error::other("missing stdout"))?,
    );
    input.write_all(INITIALIZE.as_bytes()).await?;
    input.write_all(b"\n").await?;
    input.flush().await?;
    let mut reply = String::new();
    tokio::time::timeout(Duration::from_secs(15), output.read_line(&mut reply)).await??;
    if !reply.contains("\"id\":1") || !reply.contains("\"protocolVersion\":\"2025-11-25\"") {
        return Err(io::Error::other(
            "initialize did not return the expected id and version",
        ));
    }
    let mode = if entry.is_some() {
        "node npx-cli.js"
    } else {
        "npx.cmd"
    };
    println!(
        "{mode}: parent={} npx={:?} initialize id=1 protocolVersion=2025-11-25",
        std::process::id(),
        child.id()
    );
    if keep_alive {
        // The harness forcibly terminates this parent while the server is still running.
        tokio::time::sleep(Duration::from_secs(45)).await;
    }
    child.start_kill()?;
    child.wait().await?;
    Ok(())
}
