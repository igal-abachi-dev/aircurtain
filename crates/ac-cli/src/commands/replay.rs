//! `replay <frame-id> [--sandbox]`: replays a recorded request through its session's
//! control endpoint (the same path as the UI's Replay button) and prints the response.

use std::io::Write as _;

use ac_api::control_client::{self, ControlClientError};
use ac_store::Store;
use serde_json::{Value, json};

use crate::{
    cli::{GlobalArgs, ReplayArgs},
    commands::runtime,
    exit::{ExitCode, Outcome},
    logging::say,
    output, paths,
};

/// Runs `replay`.
pub fn run(global: &GlobalArgs, args: &ReplayArgs) -> Outcome {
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
    let detail = match store.frame(args.frame_id) {
        Ok(Some(detail)) => detail,
        Ok(None) => {
            say(format!("no frame {}", args.frame_id));
            return ExitCode::UsageOrConfig.into();
        }
        Err(error) => {
            say(format!("store query failed: {error}"));
            return ExitCode::Internal.into();
        }
    };
    // A response frame replays its request.
    let request_frame = if detail.row.kind == "request" {
        Some((detail.row.id, detail.raw.clone()))
    } else {
        detail
            .pair
            .as_ref()
            .filter(|p| p.kind == "request")
            .and_then(|p| store.frame(p.id).ok().flatten())
            .map(|d| (d.row.id, d.raw))
    };
    let Some((frame_id, raw)) = request_frame else {
        say(format!(
            "frame {} is not a request and has no paired request",
            args.frame_id
        ));
        return ExitCode::UsageOrConfig.into();
    };
    let Ok(request) = serde_json::from_slice::<Value>(&raw) else {
        say("the recorded request is not complete JSON (it was truncated in the store)");
        return ExitCode::UsageOrConfig.into();
    };
    let session = match store.session(&detail.row.session_id) {
        Ok(Some(session)) => session,
        _ => {
            say("the frame's session is not in the store");
            return ExitCode::UsageOrConfig.into();
        }
    };
    let (Some(addr), Some(token), None) = (
        session.control_addr,
        session.control_token,
        session.ended_at,
    ) else {
        say("session not live; replay needs its wrap process running");
        return ExitCode::UsageOrConfig.into();
    };
    let body = json!({
        "request": request,
        "target": if args.sandbox { "sandbox" } else { "live" },
        "original_frame_id": frame_id,
    });
    let rt = match runtime(false) {
        Ok(rt) => rt,
        Err(outcome) => return outcome,
    };
    match rt.block_on(control_client::replay(&addr, &token, &body)) {
        Ok(value) => {
            let text = serde_json::to_string_pretty(value.get("response").unwrap_or(&value))
                .unwrap_or_default();
            let _ = writeln!(output::out(), "{text}");
            ExitCode::Ok.into()
        }
        Err(ControlClientError::Unreachable(_)) => {
            say("session not live; replay needs its wrap process running");
            ExitCode::UsageOrConfig.into()
        }
        Err(error) => {
            say(error.to_string());
            ExitCode::Upstream.into()
        }
    }
}
