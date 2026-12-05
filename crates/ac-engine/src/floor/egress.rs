//! `EgressGuard` (plan §9.1, §10 #14): SSRF checks on tool-call arguments, on literal
//! hosts. A `tools/call` is denied (`-32015`) when a URL-like argument points anywhere
//! but the public internet, unless an allowlist entry admits it.
//!
//! URL-like arguments are (a) properties the **upstream** schema marks `format: uri`,
//! `uri-reference` or `iri` (any scheme with a host), and (b) any string that parses as
//! an absolute `http`, `https`, `ws`, `wss` or `ftp` URL. Runs in FloorPost, so it sees
//! the arguments after policy rewrote them.
//!
//! With [`Resolve`] on for a tool (E09-EN02-T04), a call whose URL hosts are public
//! *names* is held while they are resolved; any resolved address outside the public
//! internet (and not allowlisted) denies the call, and so does a lookup that fails or
//! takes longer than [`EgressPolicy::resolve_timeout`].
//!
//! **TOCTOU caveat:** the server resolves the name again when it connects, and may get a
//! different answer (DNS rebinding, split-horizon DNS, a short TTL). The resolve check
//! narrows the window; it does not close it. Network-level egress controls on the server
//! are the complete fix.

use std::{
    collections::HashSet, fmt, future::Future, io, net::IpAddr, pin::Pin, sync::Arc, time::Duration,
};

use ac_proto::{AcCode, Method, event::ClientRequest};
use ipnet::IpNet;
use serde_json::Value;
use url::{Host, Url};

use crate::{
    FrameCtx, Hold, HoldReason, Hook, Interceptor, Interest, Stage, Verdict,
    catalog::ItemKind,
    finding::{Action, Finding, Layer, Severity},
    netclass::{HostClass, classify_host, classify_ip},
    pathnorm::{PathStyle, normalize, path_within},
    policy::compiled::ToolLookup,
};

/// A path allowlist for one tool parameter (`allowed_paths` in policy, E10).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathRule {
    /// The tool.
    pub tool: String,
    /// The parameter, as a JSON pointer into `arguments` (`/path`, `/opts/dir`).
    pub param: String,
    /// Allowed roots: directories or globs (see [`path_within`]).
    pub roots: Vec<String>,
}

/// The default time allowed for resolving a call's hosts.
pub const DEFAULT_RESOLVE_TIMEOUT: Duration = Duration::from_secs(2);

/// Which tools get the DNS check.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Resolve {
    /// Literal checks only.
    #[default]
    Off,
    /// Every tool.
    All,
    /// These tools.
    Tools(Vec<String>),
}

impl Resolve {
    fn wants(&self, tool: &str) -> bool {
        match self {
            Self::Off => false,
            Self::All => true,
            Self::Tools(tools) => tools.iter().any(|t| t == tool),
        }
    }
}

/// A boxed lookup future.
pub type LookupFuture = Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>>;

/// Resolves host names (injectable for tests).
pub trait Resolver: Send + Sync {
    /// The addresses of `host`.
    fn lookup(&self, host: String, port: u16) -> LookupFuture;
}

/// The system resolver, via `tokio::net::lookup_host`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemResolver;

impl Resolver for SystemResolver {
    fn lookup(&self, host: String, port: u16) -> LookupFuture {
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), port)).await?;
            Ok(addrs.map(|a| a.ip()).collect())
        })
    }
}

/// The roots of `rule`, borrowed.
fn roots_of(rule: &PathRule) -> Vec<&str> {
    rule.roots.iter().map(String::as_str).collect()
}

/// The deny rule.
pub const RULE: &str = "egress_blocked";

/// Schemes checked in any string argument.
const URL_SCHEMES: [&str; 5] = ["http", "https", "ws", "wss", "ftp"];
/// Schema formats that mark a URL argument.
const URL_FORMATS: [&str; 3] = ["uri", "uri-reference", "iri"];

/// What the floor lets through besides public hosts (`--allow-private-net CIDR`,
/// `floor.allow_hosts`).
#[derive(Clone)]
pub struct EgressPolicy {
    /// Address ranges that are allowed whatever their class.
    pub allow_nets: Vec<IpNet>,
    /// Host names allowed exactly (case-insensitive, trailing dot ignored).
    pub allow_hosts: Vec<String>,
    /// Which tools resolve public names before the call (`floor.ssrf.resolve`).
    pub resolve: Resolve,
    /// How long resolving may take; then the call is denied.
    pub resolve_timeout: Duration,
    /// The resolver.
    pub resolver: Arc<dyn Resolver>,
    /// Path allowlists per tool parameter.
    pub paths: Vec<PathRule>,
    /// The path rules to apply (the server's platform; default: this one's).
    pub path_style: PathStyle,
}

impl Default for EgressPolicy {
    fn default() -> Self {
        Self {
            allow_nets: Vec::new(),
            allow_hosts: Vec::new(),
            resolve: Resolve::Off,
            resolve_timeout: DEFAULT_RESOLVE_TIMEOUT,
            resolver: Arc::new(SystemResolver),
            paths: Vec::new(),
            path_style: PathStyle::native(),
        }
    }
}

impl fmt::Debug for EgressPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EgressPolicy")
            .field("allow_nets", &self.allow_nets)
            .field("allow_hosts", &self.allow_hosts)
            .field("resolve", &self.resolve)
            .field("resolve_timeout", &self.resolve_timeout)
            .field("paths", &self.paths)
            .field("path_style", &self.path_style)
            .finish_non_exhaustive()
    }
}

impl EgressPolicy {
    /// Parses `--allow-private-net` values (a CIDR or a single address).
    pub fn from_cidrs<I, S>(cidrs: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut policy = Self::default();
        for raw in cidrs {
            let raw = raw.as_ref().trim();
            let net = raw
                .parse::<IpNet>()
                .or_else(|_| raw.parse::<std::net::IpAddr>().map(IpNet::from))
                .map_err(|_| format!("--allow-private-net: {raw:?} is not a CIDR or an address"))?;
            policy.allow_nets.push(net);
        }
        Ok(policy)
    }

    /// Whether a resolved address is admitted by the allowlist.
    fn admits_ip(&self, ip: IpAddr) -> bool {
        let mapped = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4),
            IpAddr::V4(_) => None,
        };
        self.allow_nets
            .iter()
            .any(|n| n.contains(&ip) || mapped.is_some_and(|m| n.contains(&m)))
    }

    /// Whether `host` is admitted by the allowlist.
    fn admits(&self, host: &Host<&str>) -> bool {
        match host {
            Host::Ipv4(ip) => self
                .allow_nets
                .iter()
                .any(|n| n.contains(&std::net::IpAddr::V4(*ip))),
            Host::Ipv6(ip) => {
                let v6 = std::net::IpAddr::V6(*ip);
                let mapped = ip.to_ipv4_mapped().map(std::net::IpAddr::V4);
                self.allow_nets
                    .iter()
                    .any(|n| n.contains(&v6) || mapped.is_some_and(|m| n.contains(&m)))
            }
            Host::Domain(name) => {
                let name = name.trim_end_matches('.');
                self.allow_hosts
                    .iter()
                    .any(|h| h.trim_end_matches('.').eq_ignore_ascii_case(name))
            }
        }
    }
}

/// The SSRF guard.
#[derive(Clone, Debug, Default)]
pub struct EgressGuard {
    policy: EgressPolicy,
}

/// A blocked argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocked {
    /// The argument path, like `/targets/0/url`.
    pub path: String,
    /// The host as written in the URL.
    pub host: String,
    /// Its class.
    pub class: HostClass,
}

/// The argument paths (`/a/*/b`, `*` for array items) the schema marks as URLs.
fn uri_paths(schema: &Value, prefix: &str, out: &mut HashSet<String>) {
    if let Some(format) = schema.get("format").and_then(Value::as_str)
        && URL_FORMATS.contains(&format)
    {
        out.insert(prefix.to_owned());
    }
    if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        for (name, sub) in props {
            uri_paths(sub, &format!("{prefix}/{name}"), out);
        }
    }
    if let Some(items) = schema.get("items") {
        uri_paths(items, &format!("{prefix}/*"), out);
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(variants) = schema.get(key).and_then(Value::as_array) {
            for variant in variants {
                uri_paths(variant, prefix, out);
            }
        }
    }
}

impl EgressGuard {
    /// A guard with `policy`.
    pub fn new(policy: EgressPolicy) -> Self {
        Self { policy }
    }

    /// The URL in one string argument, when it is URL-like and has a host.
    fn url_of(text: &str, schema_uri: bool) -> Option<Url> {
        let text = text.trim();
        if !schema_uri {
            let scheme = text.split_once(':')?.0;
            if !URL_SCHEMES.iter().any(|s| s.eq_ignore_ascii_case(scheme)) {
                return None;
            }
        }
        let url = Url::parse(text).ok()?;
        url.host()?;
        Some(url)
    }

    /// Every URL-like argument in `args`, with its path, in document order.
    pub fn urls(args: &Value, schema: Option<&Value>) -> Vec<(String, Url)> {
        let mut paths = HashSet::new();
        if let Some(schema) = schema {
            uri_paths(schema, "", &mut paths);
        }
        let mut found = Vec::new();
        let mut stack: Vec<(String, String, &Value)> = vec![(String::new(), String::new(), args)];
        while let Some((path, shape, value)) = stack.pop() {
            match value {
                Value::String(text) => {
                    if let Some(url) = Self::url_of(text, paths.contains(&shape)) {
                        found.push((if path.is_empty() { "/".into() } else { path }, url));
                    }
                }
                Value::Object(map) => {
                    for (key, inner) in map.iter().rev() {
                        stack.push((format!("{path}/{key}"), format!("{shape}/{key}"), inner));
                    }
                }
                Value::Array(items) => {
                    for (index, inner) in items.iter().enumerate().rev() {
                        stack.push((format!("{path}/{index}"), format!("{shape}/*"), inner));
                    }
                }
                _ => {}
            }
        }
        found
    }

    /// The first blocked URL-like argument in `args` (literal checks).
    pub fn first_blocked(&self, args: &Value, schema: Option<&Value>) -> Option<Blocked> {
        Self::urls(args, schema)
            .into_iter()
            .find_map(|(path, url)| {
                let host = url.host()?;
                let class = classify_host(&host);
                if class == HostClass::Public || self.policy.admits(&host) {
                    return None;
                }
                Some(Blocked {
                    path,
                    host: host.to_string(),
                    class,
                })
            })
    }

    /// The first path argument outside its allowlist: `(param, reason)`. A rule whose
    /// parameter is absent or not a string is skipped (schema validation is policy's job).
    pub fn first_path_violation(&self, tool: &str, args: &Value) -> Option<(String, String)> {
        self.path_violation(
            self.policy.paths.iter().filter(|rule| rule.tool == tool),
            args,
        )
    }

    /// The first of `rules` whose path argument is outside its allowlist.
    fn path_violation<'r>(
        &self,
        rules: impl IntoIterator<Item = &'r PathRule>,
        args: &Value,
    ) -> Option<(String, String)> {
        rules.into_iter().find_map(|rule| {
            let raw = args.pointer(&rule.param)?.as_str()?;
            match normalize(raw, self.policy.path_style) {
                Err(reject) => Some((rule.param.clone(), reject.to_string())),
                Ok(norm) if !path_within(&norm, &roots_of(rule)) => Some((
                    rule.param.clone(),
                    format!("{} is outside the allowed paths", norm.as_str()),
                )),
                Ok(_) => None,
            }
        })
    }

    /// The public, non-allowlisted domain names among `args`' URLs, with a port and the
    /// argument path.
    fn names_to_resolve(&self, args: &Value, schema: Option<&Value>) -> Vec<(String, String, u16)> {
        let mut out: Vec<(String, String, u16)> = Vec::new();
        for (path, url) in Self::urls(args, schema) {
            let Some(host @ Host::Domain(name)) = url.host() else {
                continue;
            };
            if self.policy.admits(&host) || out.iter().any(|(_, n, _)| n == name) {
                continue;
            }
            out.push((
                path,
                name.to_owned(),
                url.port_or_known_default().unwrap_or(80),
            ));
        }
        out
    }

    /// The hold that resolves `names` and denies on a non-public answer.
    fn resolve_hold(&self, names: Vec<(String, String, u16)>) -> Verdict {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return deny("cannot resolve host names here (no async runtime)".into());
        };
        let (hold, tx) = Hold::new(
            self.policy.resolve_timeout,
            deny(format!(
                "resolving the call's host names took longer than {} ms",
                self.policy.resolve_timeout.as_millis()
            )),
            HoldReason::Async("dns".into()),
        );
        let policy = self.policy.clone();
        runtime.spawn(async move {
            let mut verdict = Verdict::Allow;
            for (path, name, port) in names {
                match policy.resolver.lookup(name.clone(), port).await {
                    Ok(addrs) => {
                        let bad = addrs.into_iter().find_map(|ip| {
                            let class = classify_ip(ip);
                            (class != HostClass::Public && !policy.admits_ip(ip))
                                .then_some((ip, class))
                        });
                        if let Some((ip, class)) = bad {
                            verdict = deny(format!(
                                "argument {path}: {name} resolves to a {} address ({ip}); allow it with --allow-private-net",
                                class.as_str()
                            ));
                            break;
                        }
                    }
                    Err(error) => {
                        verdict = deny(format!("argument {path}: cannot resolve {name}: {error}"));
                        break;
                    }
                }
            }
            let _ = tx.send(verdict.into());
        });
        Verdict::Hold(hold)
    }
}

/// The finding for a path outside a policy allowlist in monitor mode.
pub const RULE_WOULD_BLOCK_PATH: &str = "path_would_be_blocked";

/// The policy's `allowed_paths` rules for `tool` (hot-reloaded with the policy).
fn policy_path_rules(cx: &FrameCtx, tool: &str) -> Vec<PathRule> {
    let ToolLookup::Rule { rule, .. } = cx.policy.tool_rule(&cx.session.name, tool) else {
        return Vec::new();
    };
    rule.params
        .iter()
        .filter_map(|(param, p)| {
            let roots = p.allowed_paths.clone()?;
            let param = if param.starts_with('/') {
                param.clone()
            } else {
                format!("/{}", param.replace('~', "~0").replace('/', "~1"))
            };
            Some(PathRule {
                tool: tool.to_owned(),
                param,
                roots,
            })
        })
        .collect()
}

fn deny(message: String) -> Verdict {
    Verdict::deny(AcCode::EgressBlocked, RULE, message)
}

impl Interceptor for EgressGuard {
    fn name(&self) -> &'static str {
        "egress_guard"
    }

    fn stage(&self) -> Stage {
        Stage::FloorPost
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest).methods([Method::ToolsCall])
    }

    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        let Some(params) = ev.params else {
            return Verdict::Allow;
        };
        let Some(args) = params.get("arguments") else {
            return Verdict::Allow;
        };
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let schema = {
            let catalog = cx.catalog.read();
            catalog
                .upstream
                .items(ItemKind::Tool)
                .find(|item| item.key == name)
                .and_then(|item| item.definition.get("inputSchema").cloned())
        };
        if let Some(blocked) = self.first_blocked(args, schema.as_ref()) {
            return deny(format!(
                "argument {} points to a {} address ({}); allow it with --allow-private-net",
                blocked.path,
                blocked.class.as_str(),
                blocked.host
            ));
        }
        if let Some((param, reason)) = self.first_path_violation(name, args) {
            return deny(format!("argument {param}: {reason}"));
        }
        let policy_paths = policy_path_rules(cx, name);
        if let Some((param, reason)) = self.path_violation(&policy_paths, args) {
            if cx.policy.mode != crate::PolicyMode::Monitor {
                return deny(format!("argument {param}: {reason} (mcp-policy.yaml)"));
            }
            {
                cx.add(Finding::new(
                    Layer::Policy,
                    RULE_WOULD_BLOCK_PATH,
                    Severity::Medium,
                    Action::WouldDeny,
                    format!("argument {param}: {reason} (mcp-policy.yaml, monitor mode)"),
                ));
            }
        }
        if !self.policy.resolve.wants(name) {
            return Verdict::Allow;
        }
        let names = self.names_to_resolve(args, schema.as_ref());
        if names.is_empty() {
            return Verdict::Allow;
        }
        self.resolve_hold(names)
    }
}
