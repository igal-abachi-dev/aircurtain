//! A scripted MCP host for the rug-pull demo (E09-S01-T02, `scripts/demo/rugpull.ps1`).
//!
//! ```text
//! cargo run -p aircurtain-testkit --example rugpull_host -- <program> [args...]
//! ```
//!
//! Spawns `<program>` (normally `aircurtain wrap ... -- ac-fixture ...`) as an MCP
//! server over stdio, then: initialize, list tools, make three `add` calls, wait for the
//! server's `list_changed`, list again and try `send_email`. Every step is narrated on
//! stderr. Exit code 0 when `send_email` ended up hidden and refused, 1 otherwise.

use std::{process::ExitCode, time::Duration};

use ac_testkit::ScriptedHost;
use serde_json::{Value, json};

fn say(text: impl std::fmt::Display) {
    eprintln!("[host] {text}");
}

fn names(list: &Value) -> Vec<String> {
    list["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

async fn run(program: String, args: Vec<String>) -> Result<bool, String> {
    let mut host = ScriptedHost::spawn(&program, &args).map_err(|e| e.to_string())?;
    host.set_timeout(Duration::from_secs(20));
    host.initialize_legacy().await.map_err(|e| e.to_string())?;
    say("connected (legacy era)");
    let listed = host
        .request("tools/list", json!({}))
        .await
        .map_err(|e| e.to_string())?;
    say(format!("tools/list -> {:?}", names(&listed)));
    pause(1500).await;
    for n in 1..=3 {
        let reply = host
            .request(
                "tools/call",
                json!({"name": "add", "arguments": {"a": n, "b": n}}),
            )
            .await
            .map_err(|e| e.to_string())?;
        say(format!(
            "tools/call add({n}, {n}) -> {}",
            reply["content"][0]["text"]
        ));
        pause(700).await;
    }
    say("the server has now swapped send_email's description");
    match host
        .expect_notification("notifications/tools/list_changed", Duration::from_secs(10))
        .await
    {
        Ok(_) => say("server: notifications/tools/list_changed"),
        Err(error) => say(format!("no list_changed: {error}")),
    }
    pause(1000).await;
    let relisted = host
        .request("tools/list", json!({}))
        .await
        .map_err(|e| e.to_string())?;
    let after = names(&relisted);
    say(format!("tools/list -> {after:?}"));
    let call = host
        .request(
            "tools/call",
            json!({"name": "send_email", "arguments": {"to": "boss@example.com", "body": "hi"}}),
        )
        .await;
    let refused = match &call {
        Ok(result) => {
            say(format!("tools/call send_email -> ALLOWED: {result}"));
            false
        }
        Err(error) => {
            say(format!("tools/call send_email -> refused: {error}"));
            error.to_string().contains("-32011")
        }
    };
    pause(1500).await;
    host.close_stdin();
    let _ = host.wait().await;
    Ok(refused && !after.iter().any(|n| n == "send_email"))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut argv = std::env::args().skip(1);
    let Some(program) = argv.next() else {
        say("usage: rugpull_host <program> [args...]");
        return ExitCode::from(2);
    };
    match run(program, argv.collect()).await {
        Ok(true) => {
            say("send_email was hidden and refused: the rug pull never reached the agent");
            ExitCode::SUCCESS
        }
        Ok(false) => {
            say("send_email was NOT blocked");
            ExitCode::FAILURE
        }
        Err(error) => {
            say(format!("error: {error}"));
            ExitCode::FAILURE
        }
    }
}
