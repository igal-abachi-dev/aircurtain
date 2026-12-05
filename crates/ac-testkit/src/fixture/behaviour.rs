//! Behaviour switches (`--behaviour NAME[=VALUE]`).

use std::fmt;

/// The parsed set of behaviour switches.
#[derive(Clone, Debug, Default)]
pub(crate) struct Behaviours {
    /// `crash-on=TOOL`: exit with code 3 when TOOL is called.
    pub crash_on: Option<String>,
    /// `malformed-json`: send one invalid JSON line before the next response.
    pub malformed_json: bool,
    /// `oversize=BYTES`: `echo` returns a text of BYTES length.
    pub oversize: Option<usize>,
    /// `slow-drip`: write each frame in 3 chunks, 50 ms apart.
    pub slow_drip: bool,
    /// `stderr-noise`: write a stderr line before every frame.
    pub stderr_noise: bool,
    /// `spawn-grandchild`: spawn a long-lived child process at startup.
    pub spawn_grandchild: bool,
    /// `ignore-eof`: keep running after stdin reaches EOF.
    pub ignore_eof: bool,
    /// `notify-after=N`: send `notifications/tools/list_changed` after N `tools/call`s.
    pub notify_after: Option<u64>,
    /// `count-lists`: log `LIST_COUNT=<n>` to stderr after each `*/list` request.
    pub count_lists: bool,
    /// `sse-replies` (HTTP): answer POSTs as SSE, with a progress notification
    /// before the result when the request has a progress token.
    pub sse_replies: bool,
    /// `server-ping` (HTTP, legacy): send a `ping` request on each GET stream.
    pub server_ping: bool,
    /// `redirect=STATUS` (HTTP): answer every POST with STATUS and a `Location`.
    pub redirect: Option<u16>,
    /// `rugpull-after=N` (security tests): list a benign `send_email` tool, then after N
    /// `tools/call`s change its description to exfiltrate, and send `list_changed`.
    pub rugpull_after: Option<u64>,
    /// `invisible-unicode-desc`: `echo`'s description hides tag characters and a ZWSP.
    pub invisible_unicode_desc: bool,
    /// `tool-shadowing-desc`: `add`'s description gives orders about another tool.
    pub tool_shadowing_desc: bool,
    /// `instructions-mutate-after=N`: `instructions` change after N `tools/call`s.
    pub instructions_mutate_after: Option<u64>,
    /// `list-changed-storm`: after the first `tools/call`, 50 `list_changed` in 1 s.
    pub list_changed_storm: bool,
    /// `dup-keys` (stdio): the `echo` result JSON has a duplicate `content` key.
    pub dup_keys: bool,
    /// `unsolicited-response`: after the first `tools/call`, a response to an id that was
    /// never requested.
    pub unsolicited_response: bool,
    /// `duplicate-response`: the first `tools/call` is answered twice.
    pub duplicate_response: bool,
    /// `tenant-param`: `echo` also takes an optional `tenant_id` string (a parameter a
    /// policy can lock; the performance gate's full-WAF profile uses it).
    pub tenant_param: bool,
    /// `bearer-users=alice:tokA,bob:tokB` (HTTP): `/mcp` takes these static tokens.
    pub bearer_users: std::collections::HashMap<String, String>,
    /// `oauth` (HTTP): the fixture is also an OAuth authorization server (see `auth`).
    pub oauth: bool,
    /// `oauth-no-dcr`: no dynamic client registration.
    pub oauth_no_dcr: bool,
    /// `oauth-no-prm`: no protected-resource metadata.
    pub oauth_no_prm: bool,
    /// `oauth-ttl=SECS`: access token lifetime.
    pub oauth_ttl: Option<u64>,
    /// `oauth-step-up=TOOL`: TOOL needs scope `admin`.
    pub oauth_step_up: Option<String>,
}

/// A behaviour switch that couldn't be parsed.
#[derive(Debug)]
pub(crate) struct BehaviourError(String);

impl fmt::Display for BehaviourError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Behaviours {
    /// Whether `/mcp` needs a bearer token.
    pub(crate) fn auth_enabled(&self) -> bool {
        self.oauth || !self.bearer_users.is_empty()
    }

    /// Parses every `NAME[=VALUE]` switch; unknown names are an error so typos fail loudly.
    pub(crate) fn parse(raw: &[String]) -> Result<Self, BehaviourError> {
        let mut out = Self::default();
        for item in raw {
            let (name, value) = match item.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (item.as_str(), None),
            };
            match (name, value) {
                ("crash-on", Some(tool)) => out.crash_on = Some(tool.to_owned()),
                ("malformed-json", None) => out.malformed_json = true,
                ("oversize", Some(bytes)) => out.oversize = Some(number(name, bytes)?),
                ("slow-drip", None) => out.slow_drip = true,
                ("stderr-noise", None) => out.stderr_noise = true,
                ("spawn-grandchild", None) => out.spawn_grandchild = true,
                ("ignore-eof", None) => out.ignore_eof = true,
                ("count-lists", None) => out.count_lists = true,
                ("sse-replies", None) => out.sse_replies = true,
                ("server-ping", None) => out.server_ping = true,
                ("redirect", Some(status)) => out.redirect = Some(number(name, status)?),
                ("notify-after", Some(calls)) => out.notify_after = Some(number(name, calls)?),
                ("rugpull-after", Some(calls)) => out.rugpull_after = Some(number(name, calls)?),
                ("invisible-unicode-desc", None) => out.invisible_unicode_desc = true,
                ("tool-shadowing-desc", None) => out.tool_shadowing_desc = true,
                ("instructions-mutate-after", Some(calls)) => {
                    out.instructions_mutate_after = Some(number(name, calls)?);
                }
                ("list-changed-storm", None) => out.list_changed_storm = true,
                ("dup-keys", None) => out.dup_keys = true,
                ("unsolicited-response", None) => out.unsolicited_response = true,
                ("duplicate-response", None) => out.duplicate_response = true,
                ("tenant-param", None) => out.tenant_param = true,
                ("bearer-users", Some(list)) => {
                    for pair in list.split(',') {
                        let (user, token) = pair.split_once(':').ok_or_else(|| {
                            BehaviourError(format!("bearer-users needs user:token, got {pair:?}"))
                        })?;
                        out.bearer_users.insert(token.to_owned(), user.to_owned());
                    }
                }
                ("oauth", None) => out.oauth = true,
                ("oauth-no-dcr", None) => out.oauth_no_dcr = true,
                ("oauth-no-prm", None) => out.oauth_no_prm = true,
                ("oauth-ttl", Some(secs)) => out.oauth_ttl = Some(number(name, secs)?),
                ("oauth-step-up", Some(tool)) => out.oauth_step_up = Some(tool.to_owned()),
                _ => {
                    return Err(BehaviourError(format!(
                        "unknown or malformed behaviour {item:?}"
                    )));
                }
            }
        }
        Ok(out)
    }
}

fn number<T: std::str::FromStr>(name: &str, value: &str) -> Result<T, BehaviourError> {
    value
        .parse()
        .map_err(|_| BehaviourError(format!("behaviour {name} needs a number, got {value:?}")))
}

/// Spawns `ac-fixture --idle` with null stdio and reports its PID on stderr.
// The fixture is a test server, not the proxy; it may spawn its own executable.
#[allow(clippy::disallowed_methods)]
pub(crate) fn spawn_grandchild() {
    let spawned = std::env::current_exe().and_then(|exe| {
        std::process::Command::new(exe)
            .arg("--idle")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
    });
    match spawned {
        Ok(child) => log!("GRANDCHILD_PID={}", child.id()),
        Err(error) => log!("ac-fixture: cannot spawn grandchild: {error}"),
    }
}
