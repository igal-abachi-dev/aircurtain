//! `proxy --forward-auth`: each client's own `Authorization` reaches the upstream, the
//! upstream's refusals reach the client as HTTP, and the proxy republishes the
//! upstream's OAuth metadata for its own URL.

mod support;

use ac_proxy::http::{ClientOpts, ClientToken, build_client, down::ForwardAuth};
use serde_json::{Value, json};
use support::down::{Down, MODERN_META, Reply, Upstream, send, start_with};

fn forward_auth() -> Option<ForwardAuth> {
    Some(ForwardAuth {
        upstream: String::new(),
        public_url: None,
    })
}

fn modern(id: u64, method: &str, mut params: Value) -> Value {
    params["_meta"] = serde_json::from_str(MODERN_META).unwrap();
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

async fn whoami(down: &Down, extra: &[(&str, &str)]) -> Reply {
    send(
        down,
        "POST",
        extra,
        Some(&modern(
            1,
            "tools/call",
            json!({"name": "whoami", "arguments": {}}),
        )),
    )
    .await
}

fn text(reply: &Reply) -> String {
    reply.message()["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{} {}", reply.status, reply.body))
        .to_owned()
}

#[tokio::test]
async fn forward_auth_passes_each_clients_token() {
    let down = start_with(
        Upstream::Http(&[
            "--era",
            "modern",
            "--behaviour",
            "bearer-users=alice:tokA,bob:tokB",
        ]),
        |cfg| cfg.forward_auth = forward_auth(),
    )
    .await;
    let alice = [("Authorization", "Bearer tokA")];
    let bob = [("Authorization", "Bearer tokB")];
    assert_eq!(text(&whoami(&down, &alice).await), "alice");
    assert_eq!(text(&whoami(&down, &bob).await), "bob");
    assert_eq!(text(&whoami(&down, &alice).await), "alice", "no mix-up");

    for headers in [&[][..], &[("Authorization", "Bearer wrong")][..]] {
        let refused = whoami(&down, headers).await;
        assert_eq!(refused.status, 401, "{}", refused.body);
        assert!(
            refused.headers["www-authenticate"].starts_with("Bearer"),
            "{:?}",
            refused.headers
        );
        assert_eq!(refused.json()["error"]["code"], -32014, "{}", refused.body);
    }
}

#[tokio::test]
async fn forward_auth_legacy_session_follows_its_client() {
    let down = start_with(
        Upstream::Http(&[
            "--era",
            "legacy",
            "--behaviour",
            "bearer-users=alice:tokA,bob:tokB",
        ]),
        |cfg| cfg.forward_auth = forward_auth(),
    )
    .await;
    let mut sessions = Vec::new();
    for token in ["Bearer tokA", "Bearer tokB"] {
        let init = send(
            &down,
            "POST",
            &[("Authorization", token)],
            Some(&json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}})),
        )
        .await;
        assert_eq!(init.status, 200, "{}", init.body);
        let session = init.headers["mcp-session-id"].clone();
        let done = send(
            &down,
            "POST",
            &[("Mcp-Session-Id", &session), ("Authorization", token)],
            Some(&json!({"jsonrpc":"2.0","method":"notifications/initialized"})),
        )
        .await;
        assert_eq!(done.status, 202, "{}", done.body);
        sessions.push((session, token));
    }
    for (expected, (session, token)) in ["alice", "bob"].iter().zip(&sessions) {
        let call = send(
            &down,
            "POST",
            &[("Mcp-Session-Id", session), ("Authorization", token)],
            Some(&json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"whoami","arguments":{}}})),
        )
        .await;
        assert_eq!(&text(&call), expected);
    }
}

#[tokio::test]
async fn without_forward_auth_client_credentials_stay_here() {
    let mut down = start_with(
        Upstream::Http(&["--era", "modern", "--behaviour", "bearer-users=alice:tokA"]),
        |_| {},
    )
    .await;
    let reply = whoami(&down, &[("Authorization", "Bearer tokA")]).await;
    assert_eq!(
        reply.status, 200,
        "an ordinary JSON-RPC error: {}",
        reply.body
    );
    let error = &reply.message()["error"];
    assert_eq!(error["code"], -32014, "{}", reply.body);
    assert!(
        error["message"].as_str().unwrap().contains("HTTP 401"),
        "{}",
        reply.body
    );
    // The upstream saw no credential at all, not the client's.
    down.log_line("UNAUTHORIZED reason=missing").await;
}

#[tokio::test]
async fn forward_auth_republishes_protected_resource_metadata() {
    let down = start_with(
        Upstream::Http(&["--era", "modern", "--behaviour", "oauth"]),
        |cfg| {
            cfg.forward_auth = forward_auth();
            cfg.client_token = Some(ClientToken {
                token: "ct".into(),
                forward_auth: true,
            });
        },
    )
    .await;
    let base = format!("http://{}", down.host());
    let metadata = format!("{base}/.well-known/oauth-protected-resource/mcp");

    // The proxy's own token is checked first.
    let no_client_token = whoami(&down, &[]).await;
    assert_eq!(no_client_token.status, 401);
    assert_eq!(no_client_token.headers["www-authenticate"], "Bearer");

    // The upstream's refusal names this proxy's metadata.
    let refused = whoami(&down, &[("X-Aircurtain-Token", "ct")]).await;
    assert_eq!(refused.status, 401, "{}", refused.body);
    let challenge = &refused.headers["www-authenticate"];
    assert!(
        challenge.contains(&format!("resource_metadata=\"{metadata}\"")),
        "{challenge}"
    );
    assert!(challenge.contains("scope=\"mcp\""), "{challenge}");

    // The metadata is public (no client token) and points at this proxy.
    let client = build_client(ClientOpts::default()).unwrap();
    for url in [
        metadata.clone(),
        format!("{base}/.well-known/oauth-protected-resource"),
    ] {
        let response = client.get(&url).send().await.unwrap();
        assert_eq!(response.status(), 200, "{url}");
        let document: Value = response.json().await.unwrap();
        assert_eq!(document["resource"], format!("{base}/mcp"), "{document}");
        let issuer = document["authorization_servers"][0].as_str().unwrap();
        assert!(
            issuer.starts_with("http://127.0.0.1:") && issuer != base,
            "{document}"
        );
        assert_eq!(document["scopes_supported"], json!(["mcp", "admin"]));
    }
}
