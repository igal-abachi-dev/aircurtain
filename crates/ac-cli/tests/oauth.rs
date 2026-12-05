//! OAuth for remote servers, end to end against the fixture's authorization server:
//! `auth login` (dynamic registration, PKCE, loopback redirect), `wrap --url --oauth`
//! using, refreshing and renewing the stored sign-in, step-up, client credentials, and
//! servers without dynamic registration or resource metadata.
//!
//! No browser opens: `--no-browser` / `AIRCURTAIN_NO_BROWSER` print the sign-in URL,
//! and the test plays the browser (the fixture approves at once with a redirect).

mod support;

use std::{
    ffi::OsString,
    io::BufRead as _,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use ac_testkit::ScriptedHost;
use serde_json::{Value, json};
use support::{HttpFixture, Sandbox, bin, client, stdout};

const URL_MARKER: &str = "open this URL in a browser: ";

/// Waits for the sign-in URL in `lines`, then does what the browser would: GET the
/// authorization URL, follow its redirect to the loopback listener.
async fn play_browser(lines: Arc<Mutex<Vec<String>>>, skip: usize) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let url = loop {
        let found = lines
            .lock()
            .unwrap()
            .iter()
            .filter_map(|l| {
                l.split_once(URL_MARKER)
                    .map(|(_, url)| url.trim().to_owned())
            })
            .nth(skip);
        if let Some(url) = found {
            break url;
        }
        assert!(
            Instant::now() < deadline,
            "no sign-in URL: {:?}",
            lines.lock().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let authorize = client().get(&url).send().await.unwrap();
    assert_eq!(
        authorize.status(),
        302,
        "{url}: {}",
        authorize.text().await.unwrap()
    );
    let location = authorize.headers()["location"].to_str().unwrap().to_owned();
    assert!(location.starts_with("http://127.0.0.1:"), "{location}");
    let callback = client().get(&location).send().await.unwrap();
    assert_eq!(callback.status(), 200);
}

struct Login {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// `aircurtain auth login URL --no-browser ARGS`, playing the browser when it asks.
#[allow(clippy::disallowed_methods)]
async fn login(sandbox: &Sandbox, url: &str, args: &[&str], env: &[(&str, &str)]) -> Login {
    let mut child = Command::new(bin())
        .args(["auth", "login", url, "--no-browser"])
        .args(args)
        .envs(sandbox.env())
        .envs(env.iter().map(|(k, v)| (*k, OsString::from(v))))
        .current_dir(sandbox.project())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = lines.clone();
    let stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            sink.lock().unwrap().push(line);
        }
    });
    let browser = tokio::spawn(play_browser(lines.clone(), 0));
    let output = tokio::task::spawn_blocking(move || child.wait_with_output().unwrap())
        .await
        .unwrap();
    reader.join().unwrap();
    if output.status.success() {
        browser.await.unwrap();
    } else {
        browser.abort();
    }
    Login {
        code: output.status.code(),
        stdout: stdout(&output),
        stderr: lines.lock().unwrap().join("\n"),
    }
}

/// `aircurtain wrap --headless --url URL --oauth ARGS` under a scripted host.
fn oauth_host(sandbox: &Sandbox, url: &str, args: &[&str], env: &[(&str, &str)]) -> ScriptedHost {
    let db = sandbox.path("traces.db");
    let mut all = vec![
        "--db",
        db.to_str().unwrap(),
        "wrap",
        "--headless",
        "--name",
        "remote",
        "--url",
        url,
        "--oauth",
    ];
    all.extend_from_slice(args);
    let mut vars: Vec<(&str, OsString)> = sandbox.env();
    vars.push(("AIRCURTAIN_NO_BROWSER", "1".into()));
    vars.extend(env.iter().map(|(k, v)| (*k, OsString::from(v))));
    let mut host = ScriptedHost::spawn_with_env(bin(), all, vars).unwrap();
    host.set_timeout(Duration::from_secs(30));
    host
}

async fn whoami(host: &mut ScriptedHost) -> String {
    let result = host
        .request("tools/call", json!({"name": "whoami", "arguments": {}}))
        .await
        .unwrap_or_else(|e| panic!("{e}: {:?}", host.stderr_lines()));
    result["content"][0]["text"].as_str().unwrap().to_owned()
}

fn count(fixture: &HttpFixture, needle: &str) -> usize {
    fixture
        .lines
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.contains(needle))
        .count()
}

/// The stored sign-in files.
fn stored(sandbox: &Sandbox) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(sandbox.data().join("oauth"))
        .map(|d| d.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default()
}

#[tokio::test]
async fn auth_login_registers_and_wrap_uses_the_token() {
    let fixture = HttpFixture::start(&["--era", "modern", "--behaviour", "oauth"]);
    let sandbox = Sandbox::new();
    let url = fixture.url();

    let signed_in = login(&sandbox, &url, &[], &[]).await;
    assert_eq!(signed_in.code, Some(0), "{}", signed_in.stderr);
    assert!(
        signed_in.stdout.starts_with(&format!("signed in to {url}")),
        "{}",
        signed_in.stdout
    );
    assert!(
        signed_in.stdout.contains("registered by aircurtain"),
        "{}",
        signed_in.stdout
    );
    assert!(
        signed_in.stdout.contains("refreshed automatically"),
        "{}",
        signed_in.stdout
    );
    assert!(fixture.saw("REGISTERED=client-"));
    assert!(fixture.saw(&format!("AUTHORIZE scope=mcp resource={url}")));
    assert!(fixture.saw("TOKEN grant=authorization_code"));

    let status = sandbox.run(&["auth", "status"]);
    let status = stdout(&status);
    assert!(status.contains(&url), "{status}");
    assert!(
        !status.contains("at-") && !status.contains("rt-"),
        "no tokens: {status}"
    );
    let files = stored(&sandbox);
    assert_eq!(files.len(), 1);

    let refused_before = count(&fixture, "UNAUTHORIZED");
    let mut host = oauth_host(&sandbox, &url, &[], &[]);
    host.discover_modern().await.unwrap();
    assert_eq!(whoami(&mut host).await, "oauth-user");
    assert_eq!(count(&fixture, "AUTHORIZE scope="), 1, "no second sign-in");
    assert_eq!(
        count(&fixture, "UNAUTHORIZED"),
        refused_before,
        "the token went first"
    );
    host.close_stdin();
    assert_eq!(host.wait().await.unwrap().code(), Some(0));

    let out = sandbox.run(&["auth", "logout", &url]);
    assert_eq!(stdout(&out).trim(), format!("signed out of {url}"));
    assert!(stored(&sandbox).is_empty());
}

#[tokio::test]
async fn wrap_refreshes_a_refused_token_and_retries() {
    let fixture = HttpFixture::start(&["--era", "legacy", "--behaviour", "oauth"]);
    let sandbox = Sandbox::new();
    let url = fixture.url();
    assert_eq!(login(&sandbox, &url, &[], &[]).await.code, Some(0));

    // The server stops accepting the stored access token (revoked, say).
    let file = stored(&sandbox).remove(0);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    record["token"]["access_token"] = json!("revoked");
    std::fs::write(&file, record.to_string()).unwrap();

    let mut host = oauth_host(&sandbox, &url, &[], &[]);
    host.initialize_legacy().await.unwrap();
    assert_eq!(whoami(&mut host).await, "oauth-user");
    assert!(fixture.saw("UNAUTHORIZED reason=unknown"));
    assert!(fixture.saw("TOKEN grant=refresh_token"));
    assert_eq!(
        count(&fixture, "AUTHORIZE scope="),
        1,
        "refreshed, not signed in again"
    );
    let record: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_ne!(
        record["token"]["access_token"], "revoked",
        "the new token is stored"
    );
}

#[tokio::test]
async fn wrap_refreshes_before_expiry() {
    let fixture = HttpFixture::start(&[
        "--era",
        "modern",
        "--behaviour",
        "oauth",
        "--behaviour",
        "oauth-ttl=30",
    ]);
    let sandbox = Sandbox::new();
    let url = fixture.url();
    assert_eq!(login(&sandbox, &url, &[], &[]).await.code, Some(0));
    let refused_before = count(&fixture, "UNAUTHORIZED");
    let mut host = oauth_host(&sandbox, &url, &[], &[]);
    host.discover_modern().await.unwrap();
    assert_eq!(whoami(&mut host).await, "oauth-user");
    // 30 s is inside the one-minute margin: renewed before use, never refused.
    assert!(fixture.saw("TOKEN grant=refresh_token"));
    assert_eq!(count(&fixture, "UNAUTHORIZED"), refused_before);
}

#[tokio::test]
async fn wrap_signs_in_when_nothing_is_stored() {
    let fixture = HttpFixture::start(&["--era", "modern", "--behaviour", "oauth"]);
    let sandbox = Sandbox::new();
    let mut host = oauth_host(&sandbox, &fixture.url(), &[], &[]);
    let browser = tokio::spawn(play_browser(host.stderr_handle(), 0));
    host.discover_modern().await.unwrap();
    browser.await.unwrap();
    assert_eq!(whoami(&mut host).await, "oauth-user");
    assert!(fixture.saw("UNAUTHORIZED reason=missing"));
    assert_eq!(stored(&sandbox).len(), 1, "kept for the next start");
}

#[tokio::test]
async fn step_up_signs_in_again_with_the_larger_scope() {
    let fixture = HttpFixture::start(&[
        "--era",
        "modern",
        "--behaviour",
        "oauth",
        "--behaviour",
        "oauth-step-up=add",
    ]);
    let sandbox = Sandbox::new();
    let url = fixture.url();
    assert_eq!(login(&sandbox, &url, &[], &[]).await.code, Some(0));
    let mut host = oauth_host(&sandbox, &url, &[], &[]);
    host.discover_modern().await.unwrap();
    let browser = tokio::spawn(play_browser(host.stderr_handle(), 0));
    let sum = host
        .request(
            "tools/call",
            json!({"name": "add", "arguments": {"a": 2, "b": 3}}),
        )
        .await
        .unwrap_or_else(|e| panic!("{e}: {:?}", host.stderr_lines()));
    browser.await.unwrap();
    assert_eq!(sum["content"][0]["text"], "5");
    assert!(fixture.saw("STEP_UP tool=add"));
    assert!(fixture.saw(&format!("AUTHORIZE scope=mcp admin resource={url}")));
}

#[tokio::test]
async fn client_credentials_need_no_browser() {
    let fixture = HttpFixture::start(&["--era", "modern", "--behaviour", "oauth"]);
    let sandbox = Sandbox::new();
    let secret = [("FX_CLIENT_SECRET", "s3cret")];
    let mut host = oauth_host(
        &sandbox,
        &fixture.url(),
        &[
            "--oauth-client-credentials",
            "--oauth-client-id",
            "m2m",
            "--oauth-client-secret-env",
            "FX_CLIENT_SECRET",
        ],
        &secret,
    );
    host.discover_modern().await.unwrap();
    assert_eq!(whoami(&mut host).await, "m2m");
    assert!(fixture.saw("TOKEN grant=client_credentials"));
    assert_eq!(count(&fixture, "AUTHORIZE scope="), 0);
    let file = std::fs::read_to_string(stored(&sandbox).remove(0)).unwrap();
    assert!(file.contains("\"client_secret\""), "kept for refreshes");
}

#[tokio::test]
async fn servers_without_registration_need_a_client_id() {
    let fixture = HttpFixture::start(&[
        "--era",
        "modern",
        "--behaviour",
        "oauth",
        "--behaviour",
        "oauth-no-dcr",
    ]);
    let sandbox = Sandbox::new();
    let url = fixture.url();
    let refused = login(&sandbox, &url, &[], &[]).await;
    assert_eq!(refused.code, Some(2), "{}", refused.stderr);
    assert!(
        refused.stderr.contains("--oauth-client-id"),
        "{}",
        refused.stderr
    );

    let signed_in = login(&sandbox, &url, &["--client-id", "preregistered"], &[]).await;
    assert_eq!(signed_in.code, Some(0), "{}", signed_in.stderr);
    assert!(
        signed_in.stdout.contains("client: preregistered\n"),
        "{}",
        signed_in.stdout
    );
}

#[tokio::test]
async fn servers_without_resource_metadata_use_their_origin() {
    let fixture = HttpFixture::start(&[
        "--era",
        "legacy",
        "--behaviour",
        "oauth",
        "--behaviour",
        "oauth-no-prm",
    ]);
    let sandbox = Sandbox::new();
    let signed_in = login(&sandbox, &fixture.url(), &[], &[]).await;
    assert_eq!(signed_in.code, Some(0), "{}", signed_in.stderr);
}

#[test]
fn oauth_flags_are_checked() {
    let sandbox = Sandbox::new();
    let out = sandbox.run(&["wrap", "--headless", "--oauth", "--", "node", "x.js"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        support::stderr(&out).contains("--oauth needs the server URL"),
        "{}",
        support::stderr(&out)
    );
    let out = sandbox.run(&[
        "wrap",
        "--headless",
        "--url",
        "https://mcp.example.com/mcp",
        "--oauth",
        "--header",
        "Authorization: Bearer x",
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        support::stderr(&out).contains("can't be combined"),
        "{}",
        support::stderr(&out)
    );
    let out = sandbox.run(&[
        "wrap",
        "--headless",
        "--url",
        "http://mcp.example.com/mcp",
        "--oauth",
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        support::stderr(&out).contains("https"),
        "{}",
        support::stderr(&out)
    );
}
