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
    /// `sse-replies` (HTTP, legacy): answer POSTs as SSE, with a progress notification
    /// before the result when the request has a progress token.
    pub sse_replies: bool,
    /// `server-ping` (HTTP, legacy): send a `ping` request on each GET stream.
    pub server_ping: bool,
    /// `redirect=STATUS` (HTTP): answer every POST with STATUS and a `Location`.
    pub redirect: Option<u16>,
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
