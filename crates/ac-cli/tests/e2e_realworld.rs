//! A real-world deployment, end to end (crates/ac-testkit/realworld):
//!
//! ```text
//! MCP v2 client ──► aircurtain proxy ──► TypeScript MCP v2 gateway ──► Go (chi) orders API
//!  (official SDK)   --forward-auth        (@modelcontextprotocol/server)  (internal HTTP/JSON)
//!                   policy + lockfile     bearer auth, Zod, signed state   idempotent writes
//! ```
//!
//! Unlike the interop tests (one SDK server per runtime), this is an application: three
//! processes in three languages, user authentication, a confirmation round trip with
//! signed state, and a backend that changes data. It checks what aircurtain is for in
//! such a deployment: the traffic is recorded (both rounds of the confirmation), the
//! policy decides which tools clients see, and a pinned gateway that is updated has its
//! changed tool blocked. It also checks that the proxy keeps the application's own
//! guarantees intact: each user's token reaches the gateway, the audit identity is the
//! authenticated principal, and a repeated confirmation changes nothing twice.
//!
//! Needs Go and Node, plus `pnpm install` in crates/ac-testkit/realworld; it skips
//! without them, unless `AC_REQUIRE_REALWORLD` is set (CI), where that is a failure.

mod support;

use std::{
    ffi::OsString,
    io::BufRead as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use ac_store::{FrameQuery, Store};
use serde_json::{Value, json};
use support::{Child, Sandbox, bin, free_port, spawn_in};

const PROXY_TOKEN: &str = "ac-token";
const INTERNAL_TOKEN: &str = "internal-secret";
const USERS: &str = r#"{
  "ops-token": {"principal": "ops@example.com", "scopes": ["orders:read", "orders:write"]},
  "ops2-token": {"principal": "ops2@example.com", "scopes": ["orders:read", "orders:write"]},
  "viewer-token": {"principal": "viewer@example.com", "scopes": ["orders:read"]}
}"#;
/// The deployment's policy (also used for a manual run, see the folder's README).
const POLICY: &str = include_str!("../../ac-testkit/realworld/mcp-policy.yaml");

fn realworld_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../ac-testkit/realworld")
}

/// Go and Node, when they and the gateway's packages are installed.
fn toolchains() -> Option<(PathBuf, PathBuf)> {
    let go = which::which("go").ok();
    let node = which::which("node").ok();
    let packages = realworld_dir()
        .join("node_modules/@modelcontextprotocol/server")
        .is_dir();
    let missing = if go.is_none() {
        Some("go is not on PATH")
    } else if node.is_none() {
        Some("node is not on PATH")
    } else if !packages {
        Some("run `pnpm install` in crates/ac-testkit/realworld")
    } else {
        None
    };
    if let Some(reason) = missing {
        assert!(
            std::env::var_os("AC_REQUIRE_REALWORLD").is_none(),
            "AC_REQUIRE_REALWORLD is set but {reason}"
        );
        eprintln!("skipping the real-world test: {reason}");
        return None;
    }
    Some((go?, node?))
}

/// A service process; its `LISTENING=` value is read from stdout or stderr.
struct Service {
    child: std::process::Child,
    listening: String,
}

impl Service {
    #[allow(
        clippy::disallowed_methods,
        reason = "the test starts the gateway and the Go service directly"
    )]
    fn start(program: &Path, args: &[&str], env: &[(&str, &str)], cwd: &Path) -> Self {
        let mut child = Command::new(program)
            .args(args)
            .envs(env.iter().copied())
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("{}: {e}", program.display()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = mpsc::channel();
        let out: Box<dyn std::io::Read + Send> = Box::new(child.stdout.take().unwrap());
        let err: Box<dyn std::io::Read + Send> = Box::new(child.stderr.take().unwrap());
        for stream in [out, err] {
            let (tx, log) = (tx.clone(), log.clone());
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(stream)
                    .lines()
                    .map_while(Result::ok)
                {
                    if let Some(value) = line.strip_prefix("LISTENING=") {
                        let _ = tx.send(value.trim().to_owned());
                    }
                    log.lock().unwrap().push(line);
                }
            });
        }
        let listening = rx
            .recv_timeout(Duration::from_secs(60))
            .unwrap_or_else(|_| panic!("{} did not start: {:?}", program.display(), log));
        Self { child, listening }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The Go service, built into the sandbox and started on a free port.
fn start_orders_api(go: &Path, sandbox: &Sandbox) -> (Service, String) {
    let source = realworld_dir().join("orders-api");
    let exe = sandbox.path(&format!("orders-api{}", std::env::consts::EXE_SUFFIX));
    let built = support::run_in(
        go,
        &["build", "-o", exe.to_str().unwrap(), "."],
        &[],
        &source,
    );
    assert!(
        built.status.success(),
        "go build: {}",
        support::stderr(&built)
    );
    let service = Service::start(
        &exe,
        &["-listen", "127.0.0.1:0"],
        &[("ORDERS_INTERNAL_TOKEN", INTERNAL_TOKEN)],
        &source,
    );
    let url = format!("http://{}", service.listening);
    (service, url)
}

/// The TypeScript gateway in front of `backend`, as `release`.
fn start_gateway(node: &Path, backend: &str, release: &str) -> (Service, String) {
    let service = Service::start(
        node,
        &["gateway.mjs", "--port", "0", "--backend", backend],
        &[
            ("GATEWAY_USERS", USERS),
            ("GATEWAY_RELEASE", release),
            (
                "GATEWAY_STATE_KEY",
                "a-shared-signing-key-of-32-bytes-or-more",
            ),
            ("ORDERS_INTERNAL_TOKEN", INTERNAL_TOKEN),
        ],
        &realworld_dir(),
    );
    let url = format!("http://127.0.0.1:{}/mcp", service.listening);
    (service, url)
}

/// `aircurtain proxy --forward-auth` in front of `gateway`, with the workspace's policy
/// and (when present) lockfile; waits until it answers.
async fn start_proxy(sandbox: &Sandbox, gateway: &str) -> (Child, String) {
    let listen = format!("127.0.0.1:{}", free_port());
    let db = sandbox.path("traces.db");
    let project = sandbox.project();
    let args = [
        "--db",
        db.to_str().unwrap(),
        "proxy",
        "--listen",
        &listen,
        "--client-token",
        PROXY_TOKEN,
        "--forward-auth",
        "--name",
        "orders",
        "--workspace",
        project.to_str().unwrap(),
        "--upstream-url",
        gateway,
    ];
    let child = spawn_in(&bin(), &args, &sandbox.env(), &project);
    let url = format!("http://{listen}/mcp");
    let client = support::client();
    for _ in 0..200 {
        if client.post(&url).send().await.is_ok() {
            return (child, url);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the proxy did not start");
}

/// The official v2 client (client.mjs) as `user`; its JSON report, or its failure text.
async fn run_client(node: &Path, url: &str, user: &str, scenario: &str) -> Result<Value, String> {
    let (node, url, user, scenario) = (
        node.to_path_buf(),
        url.to_owned(),
        user.to_owned(),
        scenario.to_owned(),
    );
    let output = tokio::task::spawn_blocking(move || {
        support::run_in(
            &node,
            &["client.mjs", &url, &user, PROXY_TOKEN, &scenario],
            &[] as &[(&str, OsString)],
            &realworld_dir(),
        )
    })
    .await
    .unwrap();
    if !output.status.success() {
        return Err(support::stderr(&output));
    }
    let out = support::stdout(&output);
    Ok(serde_json::from_str(out.lines().last().unwrap_or_default()).unwrap())
}

/// The mutations the Go service made, in order.
async fn mutations(orders_api: &str) -> Vec<Value> {
    let audit: Value = support::client()
        .get(format!("{orders_api}/internal/v1/audit"))
        .header("X-Internal-Token", INTERNAL_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    audit["mutations"].as_array().cloned().unwrap_or_default()
}

/// Sends a recorded request body again through the proxy, as a client retrying it would.
async fn resend(url: &str, user: &str, body: &Value) -> Value {
    resend_to(url, user, Some(PROXY_TOKEN), body).await
}

/// Sends `body` to `url` as `user`; `proxy_token` when the URL is aircurtain's.
async fn resend_to(url: &str, user: &str, proxy_token: Option<&str>, body: &Value) -> Value {
    let mut request = support::client().post(url).bearer_auth(user);
    if let Some(token) = proxy_token {
        request = request.header("X-Aircurtain-Token", token);
    }
    let response = request
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", "2026-07-28")
        .header("Mcp-Method", "tools/call")
        .header(
            "Mcp-Name",
            body["params"]["name"].as_str().unwrap_or_default(),
        )
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    serde_json::from_str(&text)
        .ok()
        .or_else(|| {
            text.lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
                .find(|message| message.get("id").is_some())
        })
        .unwrap_or_else(|| panic!("{status}: {text}"))
}

/// The recorded `expedite_orders` requests the client sent, oldest first.
async fn recorded_expedite_calls(db: &Path) -> Vec<Value> {
    for _ in 0..100 {
        let store = Store::open(db).unwrap();
        let page = store
            .frames(&FrameQuery {
                method: Some("tools/call".into()),
                name: Some("expedite_orders".into()),
                ..FrameQuery::default()
            })
            .unwrap();
        let mut calls: Vec<Value> = page
            .items
            .iter()
            .filter(|row| row.kind == "request")
            .filter_map(|row| store.frame(row.id).ok().flatten())
            .filter_map(|detail| serde_json::from_slice(&detail.raw).ok())
            .collect();
        calls.reverse();
        if calls.len() >= 2 {
            return calls;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("both rounds of expedite_orders were not recorded");
}

fn text(result: &Value) -> String {
    result.to_string()
}

#[tokio::test]
async fn e2e_realworld_gateway_behind_aircurtain() {
    let Some((go, node)) = toolchains() else {
        return;
    };
    let sandbox = Sandbox::new();
    sandbox.write("project/mcp-policy.yaml", POLICY);
    let db = sandbox.path("traces.db");
    let (_orders, orders_api) = start_orders_api(&go, &sandbox);
    let (gateway, gateway_url) = start_gateway(&node, &orders_api, "1.0.0");
    let (proxy, url) = start_proxy(&sandbox, &gateway_url).await;

    // ── 1. The pilot: an operator's session through aircurtain ──────────────────────
    let ops = run_client(&node, &url, "ops-token", "full").await.unwrap();
    assert_eq!(ops["protocolVersion"], "2026-07-28", "{ops}");
    assert_eq!(ops["server"]["name"], "orders-gateway", "{ops}");
    // The policy exposes the lookup and the expedite; the gateway's cancel_orders stays
    // hidden, and calling it anyway is refused before it reaches the gateway.
    assert_eq!(
        ops["tools"],
        json!(["find_customer", "expedite_orders"]),
        "{ops}"
    );
    assert_eq!(
        ops["cancel"],
        json!({"thrown": "cancel_orders is hidden by mcp-policy.yaml"}),
        "{ops}"
    );
    // The lookup returns Go's record as structured content (Zod-validated by the gateway).
    let customer = &ops["customer"]["structuredContent"];
    assert_eq!(customer["name"], "Ada", "{ops}");
    assert_eq!(customer["open_orders"], 2, "{ops}");
    assert!(
        customer.get("phone").is_none(),
        "an omitted optional field: {ops}"
    );
    // Go's domain errors arrive as tool errors the model can read.
    for failed in [&ops["wrongRegion"], &ops["missingCustomer"]] {
        assert_eq!(failed["isError"], true, "{failed}");
        assert!(text(failed).contains("CUSTOMER_NOT_FOUND"), "{failed}");
    }
    // The confirmation: input_required with signed state, the form answered by the
    // client, the retry verified by the gateway, then one call to Go.
    assert_eq!(
        ops["elicitations"],
        json!(["Confirm your name to expedite orders for ada@example.com:"]),
        "{ops}"
    );
    let expedited = &ops["expedite"]["structuredContent"];
    assert_eq!(expedited["status"], "expedited", "{ops}");
    assert_eq!(expedited["replayed"], false, "{ops}");
    // The audit identity is the user aircurtain forwarded the token of, not the form.
    assert_eq!(expedited["principal"], "ops@example.com", "{ops}");
    assert_eq!(expedited["confirmed_by"], "Operator-1", "{ops}");
    let done = mutations(&orders_api).await;
    assert_eq!(done.len(), 1, "only the expedite reached Go: {done:?}");
    assert_eq!(done[0]["action"], "expedite");
    assert_eq!(done[0]["principal"], "ops@example.com");

    // A read-only user is authenticated with their own token; the gateway refuses them.
    let viewer = run_client(&node, &url, "viewer-token", "expedite")
        .await
        .unwrap();
    assert_eq!(viewer["expedite"]["isError"], true, "{viewer}");
    assert!(text(&viewer["expedite"]).contains("FORBIDDEN"), "{viewer}");
    assert!(viewer["elicitations"].as_array().unwrap().is_empty());
    // An unknown token gets the gateway's 401 through the proxy.
    let refused = run_client(&node, &url, "stolen-token", "expedite")
        .await
        .unwrap_err();
    assert!(refused.contains("401"), "{refused}");
    assert_eq!(mutations(&orders_api).await.len(), 1);

    // ── 2. The trace has both rounds of the confirmation ────────────────────────────
    let calls = recorded_expedite_calls(&db).await;
    let first = &calls[0]["params"];
    let retry = calls
        .iter()
        .find(|call| call["params"].get("requestState").is_some())
        .expect("the retry carries requestState");
    assert!(first.get("requestState").is_none(), "round 1: {first}");
    assert_eq!(
        retry["params"]["inputResponses"]["operator"]["content"]["name"], "Operator-1",
        "round 2: {retry}"
    );

    // ── 3. Retries of the confirmation ──────────────────────────────────────────────
    // The client sends its confirmation again (a lost response, a double click): the
    // gateway's idempotency key makes Go answer with the first result.
    let again = resend(&url, "ops-token", retry).await;
    assert_eq!(
        again["result"]["structuredContent"]["replayed"], true,
        "{again}"
    );
    assert_eq!(mutations(&orders_api).await.len(), 1, "no second change");
    // Another operator can't finish this one's confirmation, and a tampered state is
    // refused. Two layers check this: aircurtain matches every retry against the ask it
    // relayed in that user's session (mrtr_tamper), so neither reaches the gateway...
    let mut tampered = retry.clone();
    let state = tampered["params"]["requestState"]
        .as_str()
        .unwrap()
        .to_owned();
    tampered["params"]["requestState"] = json!(format!("x{state}"));
    for (user, body) in [("ops2-token", retry), ("ops-token", &tampered)] {
        let refused = resend(&url, user, body).await;
        assert_eq!(
            refused["error"]["data"]["aircurtain"]["rule"], "mrtr_tamper",
            "{user}: {refused}"
        );
    }
    // ...and the gateway's signed state refuses them on its own (the principal binding,
    // the signature): what protects it from a client that doesn't come through aircurtain.
    for (user, body) in [("ops2-token", retry), ("ops-token", &tampered)] {
        let refused = resend_to(&gateway_url, user, None, body).await;
        assert_eq!(refused["error"]["code"], -32602, "{user}: {refused}");
        assert!(
            text(&refused).contains("Invalid or expired requestState"),
            "{user}: {refused}"
        );
    }
    assert_eq!(mutations(&orders_api).await.len(), 1, "nothing reached Go");

    // ── 4. Pin the gateway, then update it ──────────────────────────────────────────
    // Pin what the proxy saw, from the trace database.
    let project = sandbox.project();
    let pinned = support::run_in(
        &bin(),
        &[
            "--db",
            db.to_str().unwrap(),
            "lock",
            "--server",
            "orders",
            "--workspace",
            project.to_str().unwrap(),
        ],
        &sandbox.env(),
        &project,
    );
    assert!(pinned.status.success(), "{}", support::stderr(&pinned));
    assert!(project.join("mcp.lock.json").is_file());
    drop(proxy);

    // Pinned and unchanged: everything still works.
    let (proxy, url) = start_proxy(&sandbox, &gateway_url).await;
    let same = run_client(&node, &url, "ops-token", "expedite")
        .await
        .unwrap();
    assert_eq!(
        same["tools"],
        json!(["find_customer", "expedite_orders"]),
        "{same}"
    );
    assert_eq!(
        same["expedite"]["structuredContent"]["status"], "expedited",
        "{same}"
    );
    assert_eq!(mutations(&orders_api).await.len(), 2);
    drop(proxy);
    drop(gateway);

    // Release 1.1.0 changes expedite_orders (a new parameter, a new description). The
    // pinned proxy hides the changed tool and refuses calls to it; the lookup, which
    // didn't change, keeps working.
    let (_gateway, gateway_url) = start_gateway(&node, &orders_api, "1.1.0");
    let (_proxy, url) = start_proxy(&sandbox, &gateway_url).await;
    let updated = run_client(&node, &url, "ops-token", "expedite")
        .await
        .unwrap();
    assert_eq!(updated["server"]["version"], "1.1.0", "{updated}");
    assert_eq!(updated["tools"], json!(["find_customer"]), "{updated}");
    let blocked = text(&updated["expedite"]);
    assert!(
        blocked.contains("changed since it was pinned in mcp.lock.json (description, inputSchema)"),
        "the changed tool is refused, saying what changed: {blocked}"
    );
    assert!(updated["elicitations"].as_array().unwrap().is_empty());
    assert_eq!(mutations(&orders_api).await.len(), 2, "nothing reached Go");
}
