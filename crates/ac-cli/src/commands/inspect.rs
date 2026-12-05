//! `inspect` (plan §4.6): a standalone hub over the database. The live feed comes from
//! the DB tail, so every `wrap` process shows up.

use crate::{
    cli::{GlobalArgs, InspectArgs},
    commands::runtime,
    exit::{ExitCode, Outcome},
    logging::say,
    paths,
    wiring::{Telemetry, announce_hub, start_hub},
};

/// Runs `inspect` until Ctrl+C.
pub fn run(global: &GlobalArgs, args: &InspectArgs) -> Outcome {
    let rt = match runtime(true) {
        Ok(rt) => rt,
        Err(outcome) => return outcome,
    };
    rt.block_on(async {
        let db = paths::db_path(global.db.as_deref());
        // Opening a writer creates and migrates the database if it is new.
        let telemetry = Telemetry::open(&db, Vec::new());
        let Some(hub) = announce_hub(
            start_hub(args.port, &db, workspace_policy()).await,
            !args.no_open,
        ) else {
            telemetry.close();
            return ExitCode::UsageOrConfig.into();
        };
        ac_proxy::supervisor::shutdown_signal().await;
        say("stopping the UI hub");
        hub.stop();
        telemetry.close();
        ExitCode::Ok.into()
    })
}

/// The current directory's policy and lockfile, for the hub's policy views (dev mode
/// when there is no policy, or it doesn't load).
fn workspace_policy() -> crate::wiring::HubPolicy {
    use crate::policy_locator::{LocateArgs, ModeChoice, locate, open};

    let Ok(cwd) = std::env::current_dir() else {
        return crate::wiring::HubPolicy::default();
    };
    let lock_path = Some(cwd.join(ac_engine::lock::LOCKFILE_NAME));
    let args = LocateArgs::default();
    let store = match locate(&args, |name| std::env::var_os(name), &cwd) {
        Ok(choice @ ModeChoice::Policy(_)) => match open(&choice, &args, &[], &cwd) {
            Ok(opened) => opened.store,
            Err(error) => {
                say(format!("the UI shows dev mode: {error}"));
                ac_engine::policy::PolicyStore::dev()
            }
        },
        _ => ac_engine::policy::PolicyStore::dev(),
    };
    crate::wiring::HubPolicy {
        store: Some(store),
        lock_path,
    }
}
