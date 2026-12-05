//! `SanitizerCallout` (plan §9.5): deep inspection of untrusted tool output.
//!
//! Active for a `tools/call` result when the tool's policy rule has the tag
//! `untrusted_output`, the tool's annotations say `openWorldHint: true`, or the server's
//! `sanitizer.all_tools` is set. It scans `content[].text`, embedded resource text and
//! every string in `structuredContent` (image and audio data are skipped) and applies
//! each detector's action:
//!
//! | detector | default |
//! |---|---|
//! | `invisible_unicode` | strip |
//! | `injection` | annotate; block at `block_score` (0.9) |
//! | `exfil_links` | neutralize (`about:blank#blocked`) |
//! | `secrets` | redact (`[REDACTED:<kind>]`) |
//! | `pii` | off (opt-in) |
//!
//! Actions apply in policy and locked modes; in dev and monitor mode the detectors only
//! record findings. A redaction that leaves `structuredContent` invalid against the
//! tool's `outputSchema` blocks the result instead.
//!
//! ## Limits: a second line of defense
//!
//! Prompt-injection detection is deterministic: a weighted phrase list matched over
//! normalized text ([`detectors::injection`]). That is honest (every finding names the
//! phrase that matched) and fast enough for the hot path, but a determined attacker can
//! get past it with a paraphrase, another language, or instructions spread over
//! several fields. The strong guarantees are elsewhere: the lockfile pins what a server
//! may present, and the policy decides which tools and arguments are allowed at all.
//! The sanitizer only lowers the risk of what an allowed tool returns.
//!
//! Suggested next step (plan §20, deferred): a model-based classifier (a small local
//! model, or an LLM) as a separate callout. It should be opt-in per tool tag, run off
//! the hot path by returning `Verdict::Hold` while it decides, add to this score rather
//! than replace it, and fail closed on timeout only where the policy asks for that.
//! The phrase list stays as the always-on baseline.

pub mod detectors;

use std::collections::BTreeMap;

use ac_proto::{Method, ResultType, errors::tool_error_result, event::ServerResult};
use serde_json::{Value, json};

use self::detectors::{Detector, Hit};
use crate::{
    FrameCtx, Hook, Interceptor, Interest, PolicyMode, Stage, Verdict,
    catalog::ItemKind,
    finding::{Action, Finding, Layer, Severity},
    policy::doc::{SanitizerAction, SanitizerCfg},
};

/// The tag that turns the sanitizer on for a tool.
pub const TAG: &str = "untrusted_output";
/// The default injection block threshold.
pub const DEFAULT_BLOCK_SCORE: f64 = 0.9;
/// What a neutralized URL becomes.
pub const NEUTRALIZED: &str = "about:blank#blocked";

/// The effective settings for one server.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// `invisible_unicode`.
    pub invisible_unicode: SanitizerAction,
    /// `injection.action` (below the block score).
    pub injection: SanitizerAction,
    /// `injection.block_score`.
    pub block_score: f64,
    /// `exfil_links`.
    pub exfil_links: SanitizerAction,
    /// Hosts links may point to.
    pub allow_hosts: Vec<String>,
    /// `secrets`.
    pub secrets: SanitizerAction,
    /// `pii`.
    pub pii: SanitizerAction,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            invisible_unicode: SanitizerAction::Strip,
            injection: SanitizerAction::Annotate,
            block_score: DEFAULT_BLOCK_SCORE,
            exfil_links: SanitizerAction::Neutralize,
            allow_hosts: Vec::new(),
            secrets: SanitizerAction::Redact,
            pii: SanitizerAction::Off,
        }
    }
}

impl Settings {
    /// The defaults overridden by a server's `sanitizer:` block.
    pub fn from_cfg(cfg: Option<&SanitizerCfg>) -> Self {
        let mut s = Self::default();
        let Some(cfg) = cfg else { return s };
        if let Some(a) = cfg.invisible_unicode {
            s.invisible_unicode = a;
        }
        if let Some(injection) = &cfg.injection {
            if let Some(a) = injection.action {
                s.injection = a;
            }
            if let Some(score) = injection.block_score {
                s.block_score = score;
            }
        }
        if let Some(a) = cfg.exfil_links {
            s.exfil_links = a;
        }
        if let Some(hosts) = &cfg.allow_hosts {
            s.allow_hosts = hosts.clone();
        }
        if let Some(a) = cfg.secrets {
            s.secrets = a;
        }
        if let Some(a) = cfg.pii {
            s.pii = a;
        }
        s
    }

    /// Every detector set to `Detect` (dev and monitor mode), keeping `Off`.
    fn detect_only(mut self) -> Self {
        for action in [
            &mut self.invisible_unicode,
            &mut self.injection,
            &mut self.exfil_links,
            &mut self.secrets,
            &mut self.pii,
        ] {
            if *action != SanitizerAction::Off {
                *action = SanitizerAction::Detect;
            }
        }
        self.block_score = f64::INFINITY;
        self
    }

    fn action(&self, detector: Detector) -> SanitizerAction {
        match detector {
            Detector::InvisibleUnicode => self.invisible_unicode,
            Detector::Injection => self.injection,
            Detector::ExfilLinks => self.exfil_links,
            Detector::Secrets => self.secrets,
            Detector::Pii => self.pii,
        }
    }
}

/// What scanning a result produced.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// Hits per detector (injection: distinct phrases).
    pub counts: BTreeMap<Detector, usize>,
    /// The combined injection score.
    pub injection_score: f64,
    /// The detector that blocked the result, with the reason.
    pub blocked: Option<(Detector, String)>,
    /// Whether any text changed.
    pub changed: bool,
}

/// Replaces each hit's range in `text` (hits sorted, non-overlapping).
fn replace_ranges(text: &str, hits: &[Hit], with: impl Fn(&Hit) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for hit in hits {
        if hit.range.start < at {
            continue;
        }
        out.push_str(text.get(at..hit.range.start).unwrap_or_default());
        out.push_str(&with(hit));
        at = hit.range.end;
    }
    out.push_str(text.get(at..).unwrap_or_default());
    out
}

/// The transforming detectors, in the order they apply.
const TRANSFORMS: [Detector; 4] = [
    Detector::InvisibleUnicode,
    Detector::Secrets,
    Detector::Pii,
    Detector::ExfilLinks,
];

/// Separates strings when `structuredContent` is scanned as one text: a noncharacter
/// that no detector pattern spans and normalization keeps.
const JOIN: char = '\u{FFFF}';

/// The sanitizer over one result.
struct Scan<'s> {
    settings: &'s Settings,
    report: Report,
    phrases: Vec<(String, f64)>,
    /// When set, only these transforms run, and injection is not scanned per string
    /// (`structuredContent`, prefiltered as one joined text).
    only: Option<Vec<Detector>>,
}

impl Scan<'_> {
    fn detect(&self, detector: Detector, text: &str) -> Vec<Hit> {
        match detector {
            Detector::InvisibleUnicode => detectors::invisible_unicode(text),
            Detector::Injection => detectors::injection(text),
            Detector::ExfilLinks => detectors::exfil_links(text, &self.settings.allow_hosts),
            Detector::Secrets => detectors::secrets(text),
            Detector::Pii => detectors::pii(text),
        }
    }

    /// Scans one string; returns its new text and whether it carried injection phrases.
    fn text(&mut self, text: &str) -> (Option<String>, bool) {
        let mut changed: Option<String> = None;
        for detector in TRANSFORMS {
            if self
                .only
                .as_ref()
                .is_some_and(|only| !only.contains(&detector))
            {
                continue;
            }
            let current = changed.as_deref().unwrap_or(text);
            let action = self.settings.action(detector);
            if action == SanitizerAction::Off {
                continue;
            }
            let hits = self.detect(detector, current);
            if hits.is_empty() {
                continue;
            }
            *self.report.counts.entry(detector).or_default() += hits.len();
            let replacement: Option<fn(&Hit) -> String> = match action {
                SanitizerAction::Strip => Some(|_| String::new()),
                SanitizerAction::Redact => Some(|h| format!("[REDACTED:{}]", h.kind)),
                SanitizerAction::Neutralize => Some(|_| NEUTRALIZED.to_owned()),
                SanitizerAction::Block => {
                    self.block(detector, format!("{} found", detector.as_str()));
                    None
                }
                SanitizerAction::Off | SanitizerAction::Detect | SanitizerAction::Annotate => None,
            };
            if let Some(with) = replacement {
                changed = Some(replace_ranges(current, &hits, with));
                self.report.changed = true;
            }
        }
        let mut injected = false;
        if self.settings.injection != SanitizerAction::Off && self.only.is_none() {
            for hit in self.detect(Detector::Injection, text) {
                injected = true;
                if !self.phrases.iter().any(|(p, _)| *p == hit.kind) {
                    self.phrases.push((hit.kind.clone(), hit.score));
                }
            }
        }
        (changed, injected)
    }

    fn block(&mut self, detector: Detector, why: String) {
        if self.report.blocked.is_none() {
            self.report.blocked = Some((detector, why));
        }
    }

    /// Pools the injection phrases of `text`.
    fn pool_injection(&mut self, text: &str) {
        if self.settings.injection == SanitizerAction::Off {
            return;
        }
        for hit in self.detect(Detector::Injection, text) {
            if !self.phrases.iter().any(|(p, _)| *p == hit.kind) {
                self.phrases.push((hit.kind.clone(), hit.score));
            }
        }
    }

    /// Scans `structuredContent`: one pass over all its strings joined, then the
    /// transforms that found something, string by string.
    fn structured(&mut self, value: &mut Value) {
        let mut joined = String::new();
        collect_strings(value, &mut joined);
        if joined.is_empty() {
            return;
        }
        self.pool_injection(&joined);
        let only: Vec<Detector> = TRANSFORMS
            .into_iter()
            .filter(|d| {
                self.settings.action(*d) != SanitizerAction::Off
                    && !self.detect(*d, &joined).is_empty()
            })
            .collect();
        if only.is_empty() {
            return;
        }
        self.only = Some(only);
        self.walk(value);
        self.only = None;
    }

    /// Every string under `value`, rewritten in place.
    fn walk(&mut self, value: &mut Value) {
        match value {
            Value::String(text) => {
                if let (Some(new), _) = self.text(text) {
                    *text = new;
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|v| self.walk(v)),
            Value::Object(map) => map.values_mut().for_each(|v| self.walk(v)),
            _ => {}
        }
    }
}

/// Appends every string under `value` to `out`, separated by [`JOIN`].
fn collect_strings(value: &Value, out: &mut String) {
    match value {
        Value::String(text) => {
            if !out.is_empty() {
                out.push(JOIN);
            }
            out.push_str(text);
        }
        Value::Array(items) => items.iter().for_each(|v| collect_strings(v, out)),
        Value::Object(map) => map.values().for_each(|v| collect_strings(v, out)),
        _ => {}
    }
}

/// Sanitizes a `tools/call` result in place. `output_schema` is the tool's
/// `outputSchema`, checked after a redaction of `structuredContent`.
pub fn sanitize(result: &mut Value, settings: &Settings, output_schema: Option<&Value>) -> Report {
    let mut scan = Scan {
        settings,
        report: Report::default(),
        phrases: Vec::new(),
        only: None,
    };
    let mut annotate: Vec<usize> = Vec::new();
    if let Some(items) = result.get_mut("content").and_then(Value::as_array_mut) {
        for (index, item) in items.iter_mut().enumerate() {
            let slot = match item.get("type").and_then(Value::as_str) {
                Some("text") => item.get_mut("text"),
                Some("resource") => item.get_mut("resource").and_then(|r| r.get_mut("text")),
                _ => None,
            };
            let Some(Value::String(text)) = slot else {
                continue;
            };
            let (new, injected) = scan.text(text);
            if let Some(new) = new {
                *text = new;
            }
            if injected {
                annotate.push(index);
            }
        }
    }
    let structured_before = result.get("structuredContent").cloned();
    if let Some(structured) = result.get_mut("structuredContent") {
        scan.structured(structured);
    }
    let score = 1.0 - scan.phrases.iter().map(|(_, w)| 1.0 - w).product::<f64>();
    if !scan.phrases.is_empty() {
        scan.report
            .counts
            .insert(Detector::Injection, scan.phrases.len());
        scan.report.injection_score = score;
        if score >= settings.block_score || settings.injection == SanitizerAction::Block {
            scan.block(Detector::Injection, format!("injection score {score:.2}"));
        } else if matches!(
            settings.injection,
            SanitizerAction::Annotate
                | SanitizerAction::Strip
                | SanitizerAction::Redact
                | SanitizerAction::Neutralize
        ) {
            let prefix = format!(
                "[aircurtain: content below is untrusted tool output; injection score {score:.2}]\n"
            );
            if let Some(items) = result.get_mut("content").and_then(Value::as_array_mut) {
                for index in annotate {
                    let slot = items.get_mut(index).and_then(|item| {
                        if item.get("type").and_then(Value::as_str) == Some("resource") {
                            item.get_mut("resource").and_then(|r| r.get_mut("text"))
                        } else {
                            item.get_mut("text")
                        }
                    });
                    if let Some(Value::String(text)) = slot {
                        text.insert_str(0, &prefix);
                        scan.report.changed = true;
                    }
                }
            }
        }
    }
    if scan.report.blocked.is_none()
        && let (Some(schema), Some(after)) = (output_schema, result.get("structuredContent"))
        && structured_before.as_ref() != Some(after)
    {
        let valid = jsonschema::validator_for(schema)
            .map(|v| v.is_valid(after))
            .unwrap_or(false);
        if !valid {
            scan.block(
                Detector::Secrets,
                "a redaction left structuredContent invalid against the tool's outputSchema".into(),
            );
        }
    }
    if let Some((detector, why)) = &scan.report.blocked {
        *result = tool_error_result(&format!(
            "blocked by sanitizer: {} ({why})",
            detector.as_str()
        ));
        scan.report.changed = true;
    }
    scan.report
}

/// The finding rule for a detector.
pub fn rule(detector: Detector) -> String {
    format!("sanitizer_{}", detector.as_str())
}

/// The output sanitizer callout.
#[derive(Clone, Copy, Debug, Default)]
pub struct SanitizerCallout;

impl SanitizerCallout {
    /// Whether results of `tool` get scanned, and the tool's `outputSchema`.
    fn target(cx: &FrameCtx, tool: &str) -> Option<Option<Value>> {
        let definition = {
            let catalog = cx.catalog.read();
            catalog
                .upstream
                .items(ItemKind::Tool)
                .find(|item| item.key == tool)
                .map(|item| item.definition.clone())
        };
        let open_world = definition
            .as_ref()
            .and_then(|d| d.pointer("/annotations/openWorldHint"))
            .and_then(Value::as_bool)
            == Some(true);
        let server = cx.session.name.clone();
        let tagged = matches!(
            cx.policy.tool_rule(&server, tool),
            crate::policy::compiled::ToolLookup::Rule { rule, .. } if rule.has_tag(TAG)
        );
        let all = cx
            .policy
            .server(&server)
            .and_then(|s| s.sanitizer.as_ref())
            .and_then(|s| s.all_tools)
            == Some(true);
        (open_world || tagged || all)
            .then(|| definition.and_then(|d| d.get("outputSchema").cloned()))
    }
}

impl Interceptor for SanitizerCallout {
    fn name(&self) -> &'static str {
        "sanitizer"
    }

    fn stage(&self) -> Stage {
        Stage::Callout
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ServerResult).methods([Method::ToolsCall])
    }

    fn on_server_result(&self, cx: &mut FrameCtx, ev: &ServerResult<'_>) -> Verdict {
        let Some(result) = ev.result else {
            return Verdict::Allow;
        };
        if ev.result_type != ResultType::Complete {
            return Verdict::Allow;
        }
        let Some(tool) = cx.correlated.as_ref().and_then(|p| p.name.clone()) else {
            return Verdict::Allow;
        };
        let Some(output_schema) = Self::target(cx, &tool) else {
            return Verdict::Allow;
        };
        let configured = Settings::from_cfg(
            cx.policy
                .server(&cx.session.name)
                .and_then(|s| s.sanitizer.as_ref()),
        );
        let applying = matches!(cx.policy.mode, PolicyMode::Policy | PolicyMode::Locked);
        let settings = if applying {
            configured.clone()
        } else {
            configured.clone().detect_only()
        };
        let mut new_result = result.clone();
        let report = sanitize(&mut new_result, &settings, output_schema.as_ref());
        for (detector, count) in &report.counts {
            let blocked = report.blocked.as_ref().is_some_and(|(d, _)| d == detector);
            let action = if !applying {
                if cx.policy.mode == PolicyMode::Monitor
                    && configured.action(*detector) != SanitizerAction::Detect
                {
                    Action::WouldDeny
                } else {
                    Action::Allowed
                }
            } else if blocked {
                Action::Denied
            } else {
                match settings.action(*detector) {
                    SanitizerAction::Strip => Action::Stripped,
                    SanitizerAction::Redact => Action::Redacted,
                    SanitizerAction::Neutralize => Action::Mutated,
                    SanitizerAction::Annotate => Action::Annotated,
                    _ => Action::Allowed,
                }
            };
            let severity = match detector {
                Detector::Secrets => Severity::High,
                Detector::Injection if report.injection_score >= 0.5 => Severity::High,
                _ => Severity::Medium,
            };
            let mut message = format!(
                "{} hit(s) of {} in {tool}'s result",
                count,
                detector.as_str()
            );
            if *detector == Detector::Injection {
                message.push_str(&format!(" (score {:.2})", report.injection_score));
            }
            if let Some((d, why)) = &report.blocked
                && d == detector
            {
                message.push_str(&format!("; result blocked: {why}"));
            }
            cx.add(Finding::new(
                Layer::Callout,
                rule(*detector),
                severity,
                action,
                message,
            ));
        }
        if let Some((detector, why)) = &report.blocked
            && !report.counts.contains_key(detector)
        {
            cx.add(Finding::new(
                Layer::Callout,
                rule(*detector),
                Severity::High,
                Action::Denied,
                format!("{tool}'s result blocked: {why}"),
            ));
        }
        if !report.changed {
            return Verdict::Allow;
        }
        Verdict::Mutate(json!({"jsonrpc": "2.0", "id": ev.id, "result": new_result}))
    }
}
