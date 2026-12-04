//! Era-normalized logical events (plan §8.3).
//!
//! Interceptors see these events, never wire shapes (plan §4.1 rule 7). A legacy server
//! JSON-RPC request and a modern MRTR `inputRequests` entry both become
//! [`Event::ServerRequest`]; a legacy response to it and a modern `inputResponses` entry
//! both become [`Event::ClientResponse`]. Events borrow from the frame.

use serde_json::Value;
use smallvec::SmallVec;

use crate::{
    Direction, Frame, Kind, RpcId,
    meta::{ResultType, result_type},
    method::{AskKind, Method},
};

/// A host request.
#[derive(Clone, Debug, PartialEq)]
pub struct ClientRequest<'f> {
    /// The request id.
    pub id: &'f RpcId,
    /// The method.
    pub method: &'f Method,
    /// `params`, when present.
    pub params: Option<&'f Value>,
}

/// A server response to a host request (a result or an error).
#[derive(Clone, Debug, PartialEq)]
pub struct ServerResult<'f> {
    /// The response id (`None` for an error with a `null` id).
    pub id: Option<&'f RpcId>,
    /// The method of the request it answers, when known to the correlation.
    pub for_method: Option<Method>,
    /// `result.resultType` (`Complete` when absent, and for errors).
    pub result_type: ResultType,
    /// `result`, for a success.
    pub result: Option<&'f Value>,
    /// `error`, for an error response.
    pub error: Option<&'f Value>,
}

/// How a server ask travels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskVia<'f> {
    /// A legacy JSON-RPC request from the server.
    Legacy {
        /// The server's request id.
        id: &'f RpcId,
    },
    /// One entry of an MRTR `InputRequiredResult.inputRequests`.
    Mrtr {
        /// The id of the host request the result answers.
        parent_id: &'f RpcId,
        /// The `inputRequests` key.
        key: &'f str,
    },
}

/// A server→client ask (sampling, elicitation, roots, or another server request).
#[derive(Clone, Debug, PartialEq)]
pub struct ServerAsk<'f> {
    /// The wire shape.
    pub via: AskVia<'f>,
    /// The ask's method (for example `elicitation/create`).
    pub method: Method,
    /// The ask kind, for the three ask methods (`None` for, say, a server `ping`).
    pub kind: Option<AskKind>,
    /// The ask's `params`.
    pub params: Option<&'f Value>,
}

/// How a client answer travels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerVia<'f> {
    /// A legacy JSON-RPC response from the host.
    Legacy {
        /// The response id (`None` for an error with a `null` id).
        id: Option<&'f RpcId>,
    },
    /// One entry of a modern retry's `inputResponses`.
    Mrtr {
        /// The id of the retry request carrying it.
        retry_id: &'f RpcId,
        /// The `inputResponses` key.
        key: &'f str,
    },
}

/// A host answer to a server ask.
#[derive(Clone, Debug, PartialEq)]
pub struct ClientAnswer<'f> {
    /// The wire shape.
    pub via: AnswerVia<'f>,
    /// The answer: the legacy `result`, or the MRTR `inputResponses` entry.
    pub result: Option<&'f Value>,
    /// The legacy `error`, for an error response.
    pub error: Option<&'f Value>,
    /// For legacy answers: whether the correlation knows a server ask with this id.
    /// Unsolicited answers are still emitted so the floor can drop them (fail closed).
    /// Always `true` for MRTR entries (AskCorrelation checks those).
    pub solicited: bool,
}

/// A notification, in either direction.
#[derive(Clone, Debug, PartialEq)]
pub struct Notification<'f> {
    /// The method.
    pub method: &'f Method,
    /// `params`, when present.
    pub params: Option<&'f Value>,
    /// Which way it travels.
    pub dir: Direction,
}

/// One logical event.
#[derive(Clone, Debug, PartialEq)]
pub enum Event<'f> {
    /// A host request.
    ClientRequest(ClientRequest<'f>),
    /// A server result (including an MRTR `InputRequiredResult`).
    ServerResult(ServerResult<'f>),
    /// A legacy server request, or one MRTR `inputRequests` entry.
    ServerRequest(ServerAsk<'f>),
    /// A legacy host response, or one `inputResponses` entry.
    ClientResponse(ClientAnswer<'f>),
    /// A notification.
    Notification(Notification<'f>),
}

impl Event<'_> {
    /// The method the event is about: the request's or notification's method, the ask's
    /// method, or for a result the method of the request it answers.
    pub fn method(&self) -> Option<&Method> {
        match self {
            Self::ClientRequest(request) => Some(request.method),
            Self::ServerResult(result) => result.for_method.as_ref(),
            Self::ServerRequest(ask) => Some(&ask.method),
            Self::ClientResponse(_) => None,
            Self::Notification(notification) => Some(notification.method),
        }
    }
}

/// What the session knows about outstanding requests, used to label responses.
pub trait Correlation {
    /// The method of the pending host request with this id.
    fn request_method(&self, id: &RpcId) -> Option<Method>;
    /// Whether this id belongs to a pending server→host ask.
    fn is_server_ask(&self, id: &RpcId) -> bool;
}

/// A correlation that knows nothing (tests, and frames with no session state).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoCorrelation;

impl Correlation for NoCorrelation {
    fn request_method(&self, _id: &RpcId) -> Option<Method> {
        None
    }

    fn is_server_ask(&self, _id: &RpcId) -> bool {
        false
    }
}

/// The events of one frame, inline for the common case of one or two.
pub type Events<'f> = SmallVec<[Event<'f>; 2]>;

/// Normalizes a frame into logical events, following plan §8.3 row by row. Batches and
/// invalid frames have no events; the floor handles them from the frame itself.
pub fn normalize<'f>(frame: &'f Frame, corr: &dyn Correlation) -> Events<'f> {
    let mut events = Events::new();
    let dir = frame.dir();
    match (frame.kind(), dir) {
        (Kind::Request, _) => {
            let (Some(id), Some(method)) = (frame.id(), frame.method()) else {
                return events;
            };
            let params = frame.params();
            if dir == Direction::HostToServer {
                events.push(Event::ClientRequest(ClientRequest { id, method, params }));
                if let Some(Value::Object(responses)) = params.and_then(|p| p.get("inputResponses"))
                {
                    for (key, answer) in responses {
                        events.push(Event::ClientResponse(ClientAnswer {
                            via: AnswerVia::Mrtr { retry_id: id, key },
                            result: Some(answer),
                            error: None,
                            solicited: true,
                        }));
                    }
                }
            } else {
                events.push(Event::ServerRequest(ServerAsk {
                    via: AskVia::Legacy { id },
                    method: method.clone(),
                    kind: method.ask_kind(),
                    params,
                }));
            }
        }
        (Kind::Notification, _) => {
            if let Some(method) = frame.method() {
                events.push(Event::Notification(Notification {
                    method,
                    params: frame.params(),
                    dir,
                }));
            }
        }
        (Kind::Response | Kind::ErrorResponse, Direction::ServerToHost) => {
            let id = frame.id();
            let result = frame.result();
            let result_type = result.map_or(ResultType::Complete, result_type);
            let asks = match (&result_type, id, result) {
                (ResultType::InputRequired, Some(parent_id), Some(result)) => result
                    .get("inputRequests")
                    .and_then(Value::as_object)
                    .map(|asks| (parent_id, asks)),
                _ => None,
            };
            events.push(Event::ServerResult(ServerResult {
                id,
                for_method: id.and_then(|id| corr.request_method(id)),
                result_type,
                result,
                error: frame.error(),
            }));
            if let Some((parent_id, asks)) = asks {
                for (key, ask) in asks {
                    let method =
                        Method::parse(ask.get("method").and_then(Value::as_str).unwrap_or(""));
                    events.push(Event::ServerRequest(ServerAsk {
                        via: AskVia::Mrtr { parent_id, key },
                        kind: method.ask_kind(),
                        method,
                        params: ask.get("params"),
                    }));
                }
            }
        }
        (Kind::Response | Kind::ErrorResponse, Direction::HostToServer) => {
            let id = frame.id();
            events.push(Event::ClientResponse(ClientAnswer {
                via: AnswerVia::Legacy { id },
                result: frame.result(),
                error: frame.error(),
                solicited: id.is_some_and(|id| corr.is_server_ask(id)),
            }));
        }
        (Kind::Batch | Kind::Invalid(_), _) => {}
    }
    events
}
