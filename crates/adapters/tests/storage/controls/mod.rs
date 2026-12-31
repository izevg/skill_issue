mod operations;
mod retention;
mod session;

use serde_json::json;
use skill_issue_adapters::sqlite_store::{
    ControlAction, ControlRequest, ControlResponse, FeedReplay, OperationKind, SqliteStore,
    StateEvent, session_primary_key,
};

use super::{TestResult, database, session as target, start};

fn apply(store: &SqliteStore, key: &str, action: ControlAction) -> TestResult<ControlResponse> {
    Ok(store.apply_ui_control(&ControlRequest {
        principal: "operator",
        key,
        action,
    })?)
}

fn events(replay: FeedReplay) -> TestResult<Vec<StateEvent>> {
    match replay {
        FeedReplay::Events(events) => Ok(events),
        FeedReplay::Resync => Err("Feed required resync".into()),
    }
}
