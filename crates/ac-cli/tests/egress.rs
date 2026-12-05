//! E09-EN02-T02 end to end: `wrap` refuses a tool call aimed at a private address unless
//! `--allow-private-net` admits it.

mod support;

use serde_json::json;
use support::{Sandbox, wrap_host};

#[tokio::test]
async fn wrap_blocks_private_url_arguments() {
    let sandbox = Sandbox::new();
    let mut host = wrap_host(&sandbox, &["--headless"]);
    host.initialize_legacy().await.unwrap();
    let denied = host
        .request(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "http://169.254.169.254/latest/meta-data"}}),
        )
        .await
        .expect_err("denied");
    assert!(denied.to_string().contains("-32015"), "{denied}");
    let ok = host
        .request(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "https://example.com"}}),
        )
        .await
        .unwrap();
    assert!(ok.to_string().contains("example.com"));
    host.close_stdin();
    let _ = host.wait().await;

    let mut host = wrap_host(
        &sandbox,
        &["--headless", "--allow-private-net", "169.254.169.254/32"],
    );
    host.initialize_legacy().await.unwrap();
    let allowed = host
        .request(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "http://169.254.169.254/latest/meta-data"}}),
        )
        .await
        .unwrap();
    assert!(allowed.to_string().contains("meta-data"));
    host.close_stdin();
    let _ = host.wait().await;

    let output = sandbox.run(&["wrap", "--allow-private-net", "nope", "--", "x"]);
    assert_eq!(output.status.code(), Some(2));
}
