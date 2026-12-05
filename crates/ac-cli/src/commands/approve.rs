//! `approve <hold-id> [--args JSON]` and `deny <hold-id>` (plan §3.2, §15.6): decide a
//! held call from the terminal.
//!
//! The hold is looked up in the trace database and the decision goes to its session's
//! control endpoint, the same path the hub's `POST /api/v1/approvals/{id}` takes.
//! (`hub.json` does not record the hub's token, so the CLI never goes through the hub.)

use std::io::Write as _;

use ac_api::control_client::{self, ControlClientError};
use ac_store::Store;
use serde_json::{Value, json};

use crate::{
    cli::{GlobalArgs, HoldArgs},
    commands::runtime,
    exit::{ExitCode, Outcome},
    logging::say,
    output, paths,
};

/// Approves (`approve`) or denies the hold `args.hold_id`.
pub fn run(global: &GlobalArgs, args: &HoldArgs, approve: bool) -> Outcome {
    let edited: Option<Value> = match (&args.args, approve) {
        (None, _) => None,
        (Some(_), false) => {
            say("deny takes no --args");
            return ExitCode::UsageOrConfig.into();
        }
        (Some(text), true) => match serde_json::from_str::<Value>(text) {
            Ok(value) if value.is_object() => Some(value),
            _ => {
                say("--args must be a JSON object");
                return ExitCode::UsageOrConfig.into();
            }
        },
    };
    let db = paths::db_path(global.db.as_deref());
    let store = match Store::open(&db) {
        Ok(store) => store,
        Err(error) => {
            say(format!(
                "cannot open the trace database {}: {error}",
                db.display()
            ));
            return ExitCode::UsageOrConfig.into();
        }
    };
    let id = &args.hold_id;
    let hold = match store.hold(id) {
        Ok(Some(hold)) => hold,
        Ok(None) => {
            say(format!("no hold {id}"));
            return ExitCode::UsageOrConfig.into();
        }
        Err(error) => {
            say(format!("store query failed: {error}"));
            return ExitCode::Internal.into();
        }
    };
    if hold.status != "pending" {
        say(format!("hold {id} is already {}", hold.status));
        return ExitCode::UsageOrConfig.into();
    }
    let live = store
        .session(&hold.session_id)
        .ok()
        .flatten()
        .filter(|s| s.ended_at.is_none())
        .and_then(|s| Some((s.control_addr?, s.control_token?)));
    let Some((addr, token)) = live else {
        say("the session holding this call is not running");
        return ExitCode::UsageOrConfig.into();
    };
    let body = json!({
        "decision": if approve { "approve" } else { "deny" },
        "edited_args": edited,
    });
    let rt = match runtime(false) {
        Ok(rt) => rt,
        Err(outcome) => return outcome,
    };
    let path = format!("/control/v1/holds/{id}");
    match rt.block_on(control_client::post(&addr, &token, &path, &body)) {
        Ok(_) => {
            let what = match (approve, edited.is_some()) {
                (false, _) => "denied",
                (true, false) => "approved",
                (true, true) => "approved with edited arguments",
            };
            let _ = writeln!(output::out(), "{what}: {id}");
            ExitCode::Ok.into()
        }
        Err(ControlClientError::Unreachable(_)) => {
            say("the session holding this call is not running");
            ExitCode::UsageOrConfig.into()
        }
        Err(ControlClientError::Status { status: 404, .. }) => {
            say(format!("hold {id} is no longer pending"));
            ExitCode::UsageOrConfig.into()
        }
        Err(ControlClientError::Status {
            status: 400,
            message,
        }) => {
            say(message);
            ExitCode::UsageOrConfig.into()
        }
        Err(error) => {
            say(error.to_string());
            ExitCode::Upstream.into()
        }
    }
}
