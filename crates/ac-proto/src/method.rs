//! MCP method names for both protocol eras.

use std::{convert::Infallible, fmt, str::FromStr, sync::Arc};

/// The `tasks/*` methods (experimental core feature in 2025-11-25, extension in 2026-07-28).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TaskMethod {
    /// `tasks/get`
    Get,
    /// `tasks/update`
    Update,
    /// `tasks/result`
    Result,
    /// `tasks/list`
    List,
    /// `tasks/cancel`
    Cancel,
}

/// The kind of a server→client ask (a legacy JSON-RPC request, or an MRTR entry).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AskKind {
    /// `sampling/createMessage`
    Sampling,
    /// `elicitation/create`
    Elicitation,
    /// `roots/list`
    Roots,
}

/// A JSON-RPC method. Parsing is infallible and case-sensitive: unknown names
/// (including different casing) become [`Method::Other`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Method {
    /// `initialize` (legacy)
    Initialize,
    /// `notifications/initialized` (legacy)
    Initialized,
    /// `server/discover` (modern)
    ServerDiscover,
    /// `ping` (removed in 2026-07-28)
    Ping,
    /// `logging/setLevel` (removed in 2026-07-28)
    LoggingSetLevel,
    /// `completion/complete`
    CompletionComplete,
    /// `tools/list`
    ToolsList,
    /// `tools/call`
    ToolsCall,
    /// `prompts/list`
    PromptsList,
    /// `prompts/get`
    PromptsGet,
    /// `resources/list`
    ResourcesList,
    /// `resources/read`
    ResourcesRead,
    /// `resources/templates/list`
    ResourceTemplatesList,
    /// `resources/subscribe`
    ResourcesSubscribe,
    /// `resources/unsubscribe`
    ResourcesUnsubscribe,
    /// `subscriptions/listen` (modern)
    SubscriptionsListen,
    /// `sampling/createMessage`
    SamplingCreateMessage,
    /// `elicitation/create`
    ElicitationCreate,
    /// `roots/list`
    RootsList,
    /// `notifications/cancelled`
    Cancelled,
    /// `notifications/progress`
    Progress,
    /// `notifications/message`
    Message,
    /// `notifications/tools/list_changed`
    ToolsListChanged,
    /// `notifications/prompts/list_changed`
    PromptsListChanged,
    /// `notifications/resources/list_changed`
    ResourcesListChanged,
    /// `notifications/resources/updated`
    ResourcesUpdated,
    /// `notifications/roots/list_changed` (removed in 2026-07-28)
    RootsListChanged,
    /// `notifications/elicitation/complete` (removed in 2026-07-28)
    ElicitationComplete,
    /// `notifications/subscriptions/acknowledged` (modern)
    SubscriptionsAcknowledged,
    /// `tasks/*`
    Tasks(TaskMethod),
    /// Any other method name, kept verbatim.
    Other(Arc<str>),
}

/// Every known method with its wire name (`Other` excluded).
const TABLE: &[(Method, &str)] = &[
    (Method::Initialize, "initialize"),
    (Method::Initialized, "notifications/initialized"),
    (Method::ServerDiscover, "server/discover"),
    (Method::Ping, "ping"),
    (Method::LoggingSetLevel, "logging/setLevel"),
    (Method::CompletionComplete, "completion/complete"),
    (Method::ToolsList, "tools/list"),
    (Method::ToolsCall, "tools/call"),
    (Method::PromptsList, "prompts/list"),
    (Method::PromptsGet, "prompts/get"),
    (Method::ResourcesList, "resources/list"),
    (Method::ResourcesRead, "resources/read"),
    (Method::ResourceTemplatesList, "resources/templates/list"),
    (Method::ResourcesSubscribe, "resources/subscribe"),
    (Method::ResourcesUnsubscribe, "resources/unsubscribe"),
    (Method::SubscriptionsListen, "subscriptions/listen"),
    (Method::SamplingCreateMessage, "sampling/createMessage"),
    (Method::ElicitationCreate, "elicitation/create"),
    (Method::RootsList, "roots/list"),
    (Method::Cancelled, "notifications/cancelled"),
    (Method::Progress, "notifications/progress"),
    (Method::Message, "notifications/message"),
    (Method::ToolsListChanged, "notifications/tools/list_changed"),
    (
        Method::PromptsListChanged,
        "notifications/prompts/list_changed",
    ),
    (
        Method::ResourcesListChanged,
        "notifications/resources/list_changed",
    ),
    (Method::ResourcesUpdated, "notifications/resources/updated"),
    (Method::RootsListChanged, "notifications/roots/list_changed"),
    (
        Method::ElicitationComplete,
        "notifications/elicitation/complete",
    ),
    (
        Method::SubscriptionsAcknowledged,
        "notifications/subscriptions/acknowledged",
    ),
    (Method::Tasks(TaskMethod::Get), "tasks/get"),
    (Method::Tasks(TaskMethod::Update), "tasks/update"),
    (Method::Tasks(TaskMethod::Result), "tasks/result"),
    (Method::Tasks(TaskMethod::List), "tasks/list"),
    (Method::Tasks(TaskMethod::Cancel), "tasks/cancel"),
];

impl Method {
    /// Every known method (for tables and tests).
    pub fn known() -> impl Iterator<Item = &'static Method> {
        TABLE.iter().map(|(method, _)| method)
    }

    /// Parses a wire name; never fails (unknown names become [`Method::Other`]).
    pub fn parse(name: &str) -> Self {
        match name {
            "initialize" => Self::Initialize,
            "notifications/initialized" => Self::Initialized,
            "server/discover" => Self::ServerDiscover,
            "ping" => Self::Ping,
            "logging/setLevel" => Self::LoggingSetLevel,
            "completion/complete" => Self::CompletionComplete,
            "tools/list" => Self::ToolsList,
            "tools/call" => Self::ToolsCall,
            "prompts/list" => Self::PromptsList,
            "prompts/get" => Self::PromptsGet,
            "resources/list" => Self::ResourcesList,
            "resources/read" => Self::ResourcesRead,
            "resources/templates/list" => Self::ResourceTemplatesList,
            "resources/subscribe" => Self::ResourcesSubscribe,
            "resources/unsubscribe" => Self::ResourcesUnsubscribe,
            "subscriptions/listen" => Self::SubscriptionsListen,
            "sampling/createMessage" => Self::SamplingCreateMessage,
            "elicitation/create" => Self::ElicitationCreate,
            "roots/list" => Self::RootsList,
            "notifications/cancelled" => Self::Cancelled,
            "notifications/progress" => Self::Progress,
            "notifications/message" => Self::Message,
            "notifications/tools/list_changed" => Self::ToolsListChanged,
            "notifications/prompts/list_changed" => Self::PromptsListChanged,
            "notifications/resources/list_changed" => Self::ResourcesListChanged,
            "notifications/resources/updated" => Self::ResourcesUpdated,
            "notifications/roots/list_changed" => Self::RootsListChanged,
            "notifications/elicitation/complete" => Self::ElicitationComplete,
            "notifications/subscriptions/acknowledged" => Self::SubscriptionsAcknowledged,
            "tasks/get" => Self::Tasks(TaskMethod::Get),
            "tasks/update" => Self::Tasks(TaskMethod::Update),
            "tasks/result" => Self::Tasks(TaskMethod::Result),
            "tasks/list" => Self::Tasks(TaskMethod::List),
            "tasks/cancel" => Self::Tasks(TaskMethod::Cancel),
            other => Self::Other(Arc::from(other)),
        }
    }

    /// The wire name.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Other(name) => name,
            known => TABLE
                .iter()
                .find(|(method, _)| method == known)
                .map_or("", |(_, name)| name),
        }
    }

    /// The four catalog list methods, plus `server/discover`.
    pub fn is_list(&self) -> bool {
        matches!(
            self,
            Self::ToolsList
                | Self::PromptsList
                | Self::ResourcesList
                | Self::ResourceTemplatesList
                | Self::ServerDiscover
        )
    }

    /// `initialize`, `notifications/initialized` and `server/discover`.
    pub fn is_lifecycle(&self) -> bool {
        matches!(
            self,
            Self::Initialize | Self::Initialized | Self::ServerDiscover
        )
    }

    /// A catalog change notification (tools, prompts or resources `list_changed`).
    ///
    /// `notifications/roots/list_changed` is excluded: it concerns the host's roots, not
    /// the server's catalog.
    pub fn is_list_changed(&self) -> bool {
        matches!(
            self,
            Self::ToolsListChanged | Self::PromptsListChanged | Self::ResourcesListChanged
        )
    }

    /// The ask kind for server→client requests (`sampling`, `elicitation`, `roots`).
    pub fn ask_kind(&self) -> Option<AskKind> {
        match self {
            Self::SamplingCreateMessage => Some(AskKind::Sampling),
            Self::ElicitationCreate => Some(AskKind::Elicitation),
            Self::RootsList => Some(AskKind::Roots),
            _ => None,
        }
    }

    /// The `params` field naming the call target: `name` for `tools/call` and
    /// `prompts/get`, `uri` for `resources/read`.
    pub fn target_name_field(&self) -> Option<&'static str> {
        match self {
            Self::ToolsCall | Self::PromptsGet => Some("name"),
            Self::ResourcesRead => Some("uri"),
            _ => None,
        }
    }
}

impl FromStr for Method {
    type Err = Infallible;

    fn from_str(name: &str) -> Result<Self, Infallible> {
        Ok(Self::parse(name))
    }
}

impl From<&str> for Method {
    fn from(name: &str) -> Self {
        Self::parse(name)
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIRE_NAMES: [&str; 34] = [
        "initialize",
        "notifications/initialized",
        "server/discover",
        "ping",
        "logging/setLevel",
        "completion/complete",
        "tools/list",
        "tools/call",
        "prompts/list",
        "prompts/get",
        "resources/list",
        "resources/read",
        "resources/templates/list",
        "resources/subscribe",
        "resources/unsubscribe",
        "subscriptions/listen",
        "sampling/createMessage",
        "elicitation/create",
        "roots/list",
        "notifications/cancelled",
        "notifications/progress",
        "notifications/message",
        "notifications/tools/list_changed",
        "notifications/prompts/list_changed",
        "notifications/resources/list_changed",
        "notifications/resources/updated",
        "notifications/roots/list_changed",
        "notifications/elicitation/complete",
        "notifications/subscriptions/acknowledged",
        "tasks/get",
        "tasks/update",
        "tasks/result",
        "tasks/list",
        "tasks/cancel",
    ];

    #[test]
    fn method_roundtrip_all_known() {
        for name in WIRE_NAMES {
            let method = Method::parse(name);
            assert!(!matches!(method, Method::Other(_)), "{name} is known");
            assert_eq!(method.as_str(), name);
            assert_eq!(method.to_string(), name);
            assert_eq!(name.parse::<Method>(), Ok(method));
        }
        assert_eq!(Method::known().count(), WIRE_NAMES.len());
        for method in Method::known() {
            assert_eq!(&Method::parse(method.as_str()), method);
        }
    }

    #[test]
    fn method_unknown_is_other() {
        let method = Method::parse("vendor/custom");
        assert_eq!(method, Method::Other(Arc::from("vendor/custom")));
        assert_eq!(method.as_str(), "vendor/custom");
        assert_eq!(Method::parse(""), Method::Other(Arc::from("")));
    }

    #[test]
    fn method_names_are_case_sensitive() {
        assert!(matches!(Method::parse("Tools/List"), Method::Other(_)));
        assert!(matches!(Method::parse("PING"), Method::Other(_)));
        assert!(matches!(Method::parse("tools/list "), Method::Other(_)));
    }

    #[test]
    fn method_helpers() {
        assert!(Method::ToolsList.is_list() && Method::ServerDiscover.is_list());
        assert!(!Method::ToolsCall.is_list());
        assert!(Method::Initialize.is_lifecycle() && Method::Initialized.is_lifecycle());
        assert!(!Method::Ping.is_lifecycle());
        assert!(Method::ToolsListChanged.is_list_changed());
        assert!(!Method::RootsListChanged.is_list_changed());
        assert_eq!(
            Method::SamplingCreateMessage.ask_kind(),
            Some(AskKind::Sampling)
        );
        assert_eq!(
            Method::ElicitationCreate.ask_kind(),
            Some(AskKind::Elicitation)
        );
        assert_eq!(Method::RootsList.ask_kind(), Some(AskKind::Roots));
        assert_eq!(Method::Ping.ask_kind(), None);
        assert_eq!(Method::ToolsCall.target_name_field(), Some("name"));
        assert_eq!(Method::PromptsGet.target_name_field(), Some("name"));
        assert_eq!(Method::ResourcesRead.target_name_field(), Some("uri"));
        assert_eq!(Method::ToolsList.target_name_field(), None);
    }
}
