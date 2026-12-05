//! Floor configuration (plan §9.1 table, §4.1 rule 5, threat model #27).
//!
//! The floor comes from binary defaults plus CLI flags; only CLI flags may loosen it
//! (`--max-frame-bytes` up to 64 MiB, `--max-inflight`, `--allow-private-net`,
//! `--unsafe-ignore-lock`). The policy file's `floor:` block may only **tighten** what
//! that produced: lower numeric limits, enable protections, `hide` → `block_all`, and
//! narrow the egress allowlist. Anything else is a load error naming the key.

use std::{sync::Arc, time::Duration};

use ac_proto::Limits;

use crate::{
    Interceptor,
    floor::{EgressPolicy, LockEvents, LockVerifier, OnMismatch, Resolve, inflight_guard},
    policy::{
        cel::DEFAULT_DEADLINE,
        doc::{FloorYaml, LockOnMismatch, ResolveYaml},
    },
};

/// The highest frame cap `--max-frame-bytes` accepts.
pub const MAX_FRAME_BYTES_CEILING: usize = 64 * 1024 * 1024;

/// The flag that turns lock verification off.
pub const UNSAFE_IGNORE_LOCK: &str = "--unsafe-ignore-lock";

const TIGHTEN_ONLY: &str = "floor settings can only be tightened in YAML; use CLI flags";

/// A floor setting that couldn't be applied.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FloorConfigError {
    /// The YAML tried to loosen a setting.
    #[error("floor.{key}: {message} ({TIGHTEN_ONLY})")]
    Loosen {
        /// The YAML key under `floor:`.
        key: &'static str,
        /// What was asked.
        message: String,
    },
    /// A CLI value is out of range.
    #[error("{flag}: {message}")]
    Flag {
        /// The flag.
        flag: &'static str,
        /// Why.
        message: String,
    },
}

fn loosen(key: &'static str, message: impl Into<String>) -> FloorConfigError {
    FloorConfigError::Loosen {
        key,
        message: message.into(),
    }
}

/// The effective floor settings of a process.
#[derive(Clone, Debug)]
pub struct FloorConfig {
    /// The frame size cap (bytes).
    pub max_frame_bytes: usize,
    /// The in-flight request cap per session.
    pub max_inflight: usize,
    /// Verify list items against the lockfile (off only with `--unsafe-ignore-lock`).
    pub verify_lock: bool,
    /// What a lock mismatch does.
    pub on_mismatch: OnMismatch,
    /// Egress (SSRF and path) settings.
    pub egress: EgressPolicy,
    /// The CEL deadline per rule.
    pub cel_deadline: Duration,
    /// The `--unsafe-*` flags in effect, for the warning and the session row.
    pub unsafe_flags: Vec<String>,
}

impl Default for FloorConfig {
    fn default() -> Self {
        Self::defaults()
    }
}

impl FloorConfig {
    /// The plan §9.1 defaults: 16 MiB frames, 256 in flight, lock verification with
    /// hide-on-mismatch, no private-network exceptions, a 2 ms CEL deadline.
    pub fn defaults() -> Self {
        Self {
            max_frame_bytes: Limits::DEFAULT_MAX_FRAME_BYTES,
            max_inflight: inflight_guard::DEFAULT_MAX_INFLIGHT,
            verify_lock: true,
            on_mismatch: OnMismatch::HideItem,
            egress: EgressPolicy::default(),
            cel_deadline: DEFAULT_DEADLINE,
            unsafe_flags: Vec::new(),
        }
    }

    /// `--max-frame-bytes` (1 byte to 64 MiB).
    pub fn with_max_frame_bytes(mut self, bytes: usize) -> Result<Self, FloorConfigError> {
        if bytes == 0 || bytes > MAX_FRAME_BYTES_CEILING {
            return Err(FloorConfigError::Flag {
                flag: "--max-frame-bytes",
                message: format!("{bytes} is outside 1..={MAX_FRAME_BYTES_CEILING}"),
            });
        }
        self.max_frame_bytes = bytes;
        Ok(self)
    }

    /// `--max-inflight` (at least 1).
    pub fn with_max_inflight(mut self, max: usize) -> Result<Self, FloorConfigError> {
        if max == 0 {
            return Err(FloorConfigError::Flag {
                flag: "--max-inflight",
                message: "must be at least 1".to_owned(),
            });
        }
        self.max_inflight = max;
        Ok(self)
    }

    /// `--unsafe-ignore-lock`: list items are not verified against the lockfile.
    #[must_use]
    pub fn ignoring_lock(mut self) -> Self {
        self.verify_lock = false;
        if !self.unsafe_flags.iter().any(|f| f == UNSAFE_IGNORE_LOCK) {
            self.unsafe_flags.push(UNSAFE_IGNORE_LOCK.to_owned());
        }
        self
    }

    /// The egress settings from `--allow-private-net` and `--ssrf-resolve`.
    #[must_use]
    pub fn with_egress(mut self, egress: EgressPolicy) -> Self {
        self.egress = egress;
        self
    }

    /// Applies the policy's `floor:` block, which may only tighten. Nothing changes
    /// when it returns an error.
    pub fn tighten(&mut self, yaml: &FloorYaml) -> Result<(), FloorConfigError> {
        let mut next = self.clone();
        if let Some(bytes) = yaml.max_frame_bytes {
            let bytes = usize::try_from(bytes).unwrap_or(usize::MAX);
            if bytes > next.max_frame_bytes {
                return Err(loosen(
                    "max_frame_bytes",
                    format!("{bytes} is above the current cap {}", next.max_frame_bytes),
                ));
            }
            if bytes == 0 {
                return Err(loosen("max_frame_bytes", "0 would refuse every frame"));
            }
            next.max_frame_bytes = bytes;
        }
        if let Some(max) = yaml.max_inflight {
            let max = usize::try_from(max).unwrap_or(usize::MAX);
            if max > next.max_inflight {
                return Err(loosen(
                    "max_inflight",
                    format!("{max} is above the current cap {}", next.max_inflight),
                ));
            }
            if max == 0 {
                return Err(loosen("max_inflight", "0 would refuse every request"));
            }
            next.max_inflight = max;
        }
        match yaml.lock_verification {
            Some(false) if next.verify_lock => {
                return Err(loosen(
                    "lock_verification",
                    format!(
                        "false would turn lock verification off (only {UNSAFE_IGNORE_LOCK} can)"
                    ),
                ));
            }
            Some(true) => {
                next.verify_lock = true;
                next.unsafe_flags.retain(|f| f != UNSAFE_IGNORE_LOCK);
            }
            _ => {}
        }
        match yaml.lock_on_mismatch {
            Some(LockOnMismatch::Hide) if next.on_mismatch == OnMismatch::BlockAll => {
                return Err(loosen(
                    "lock_on_mismatch",
                    "hide is weaker than the current block_all",
                ));
            }
            Some(LockOnMismatch::BlockAll) => next.on_mismatch = OnMismatch::BlockAll,
            _ => {}
        }
        if let Some(hosts) = &yaml.allow_hosts {
            narrow_allowlist(&mut next.egress, hosts)?;
        }
        if let Some(resolve) = yaml.ssrf.as_ref().and_then(|s| s.resolve.as_ref()) {
            next.egress.resolve = tighten_resolve(&next.egress.resolve, resolve)?;
        }
        if let Some(ms) = yaml.cel_deadline_ms {
            let deadline = Duration::from_millis(ms);
            if deadline > next.cel_deadline {
                return Err(loosen(
                    "cel_deadline_ms",
                    format!("{ms} ms is above the current {:?}", next.cel_deadline),
                ));
            }
            next.cel_deadline = deadline;
        }
        *self = next;
        Ok(())
    }

    /// The frame limits for the readers.
    pub fn limits(&self) -> Limits {
        Limits {
            max_frame_bytes: self.max_frame_bytes,
            ..Limits::default()
        }
    }

    /// The floor interceptors, in order; the lock verifier reports to `events`.
    pub fn interceptors(&self, events: Arc<dyn LockEvents>) -> Vec<Arc<dyn Interceptor>> {
        let lock = self
            .verify_lock
            .then(|| Arc::new(LockVerifier::new(self.on_mismatch, events)));
        super::standard_from(lock, self.egress.clone(), self.max_inflight)
    }

    /// The `--unsafe-*` flags as the session row stores them (JSON), `None` without any.
    pub fn unsafe_flags_json(&self) -> Option<String> {
        (!self.unsafe_flags.is_empty())
            .then(|| serde_json::to_string(&self.unsafe_flags).unwrap_or_default())
    }

    /// One `aircurtain: UNSAFE: <flag> is active` line per flag (red when `color`).
    pub fn unsafe_warnings(&self, color: bool) -> Vec<String> {
        self.unsafe_flags
            .iter()
            .map(|flag| {
                let line = format!("aircurtain: UNSAFE: {flag} is active");
                if color {
                    format!("\u{1b}[1;31m{line}\u{1b}[0m")
                } else {
                    line
                }
            })
            .collect()
    }
}

/// `allow_hosts` keeps only the CLI allowlist entries it names; an entry the CLI didn't
/// allow would widen it.
fn narrow_allowlist(egress: &mut EgressPolicy, hosts: &[String]) -> Result<(), FloorConfigError> {
    let normalize = |h: &str| h.trim().trim_end_matches('.').to_ascii_lowercase();
    let wanted: Vec<String> = hosts.iter().map(|h| normalize(h)).collect();
    for entry in &wanted {
        let as_net = entry.parse::<ipnet::IpNet>().ok().or_else(|| {
            entry
                .parse::<std::net::IpAddr>()
                .ok()
                .map(ipnet::IpNet::from)
        });
        let known = match as_net {
            Some(net) => egress.allow_nets.contains(&net),
            None => egress.allow_hosts.iter().any(|h| normalize(h) == *entry),
        };
        if !known {
            return Err(loosen(
                "allow_hosts",
                format!("{entry} is not in the CLI allowlist (YAML may only narrow it)"),
            ));
        }
    }
    egress
        .allow_nets
        .retain(|net| wanted.contains(&net.to_string()));
    egress
        .allow_hosts
        .retain(|h| wanted.contains(&normalize(h)));
    Ok(())
}

/// `ssrf.resolve` may add tools to resolve for, never remove them.
fn tighten_resolve(current: &Resolve, yaml: &ResolveYaml) -> Result<Resolve, FloorConfigError> {
    match (current, yaml) {
        (_, ResolveYaml::All(true)) => Ok(Resolve::All),
        (Resolve::Off, ResolveYaml::All(false)) => Ok(Resolve::Off),
        (_, ResolveYaml::All(false)) => Err(loosen(
            "ssrf.resolve",
            "false would stop resolving names the CLI resolves",
        )),
        (Resolve::All, ResolveYaml::Tools(_)) => Ok(Resolve::All),
        (Resolve::Off, ResolveYaml::Tools(tools)) => Ok(Resolve::Tools(tools.clone())),
        (Resolve::Tools(cli), ResolveYaml::Tools(tools)) => {
            let mut all = cli.clone();
            for tool in tools {
                if !all.contains(tool) {
                    all.push(tool.clone());
                }
            }
            Ok(Resolve::Tools(all))
        }
    }
}
