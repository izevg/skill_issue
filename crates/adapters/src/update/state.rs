use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};
use skill_issue_application::ApplicationError;
use skill_issue_domain::update::{Event, UpdateState};

use super::failed;
use crate::files::sync_directory;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Record {
    #[serde(flatten, with = "StateRecord")]
    state: UpdateState,
    notice_claims: BTreeSet<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(remote = "UpdateState")]
struct StateRecord {
    checked_at_ms: Option<u64>,
    last_ok: bool,
    latest: Option<String>,
    error: Option<String>,
    failures: u32,
    announced: Option<String>,
    #[serde(with = "pending")]
    pending: Option<Event>,
}

#[derive(Deserialize, Serialize)]
#[serde(remote = "Event", tag = "type", rename_all = "snake_case")]
enum EventValue {
    Updated { from: String, to: String },
    Available { version: String },
    Failed { reason: String },
}

#[derive(Deserialize, Serialize)]
struct EventRecord(#[serde(with = "EventValue")] Event);

mod pending {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use skill_issue_domain::update::Event;

    use super::EventRecord;

    pub(super) fn serialize<S: Serializer>(
        value: &Option<Event>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.clone().map(EventRecord).serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Event>, D::Error> {
        Option::<EventRecord>::deserialize(deserializer).map(|record| record.map(|value| value.0))
    }
}

impl Record {
    pub(super) fn state(self) -> UpdateState {
        self.state
    }
}

pub(super) fn lock_file(path: &Path) -> Result<File, ApplicationError> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(failed)
}

pub(super) fn try_shared(lock: &File) -> Result<bool, ApplicationError> {
    available(lock.try_lock_shared())
}

pub(super) fn try_exclusive(lock: &File) -> Result<bool, ApplicationError> {
    available(lock.try_lock())
}

fn available(result: Result<(), TryLockError>) -> Result<bool, ApplicationError> {
    match result {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(error) => Err(failed(error)),
    }
}

pub(super) fn read(dir: &Path) -> Result<Record, ApplicationError> {
    match fs::read(dir.join("state.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(failed),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Record::default()),
        Err(error) => Err(failed(error)),
    }
}

fn write(dir: &Path, record: &Record) -> Result<(), ApplicationError> {
    let bytes = serde_json::to_vec(record).map_err(failed)?;
    let mut staged = tempfile::NamedTempFile::new_in(dir).map_err(failed)?;
    staged.write_all(&bytes).map_err(failed)?;
    staged.as_file().sync_all().map_err(failed)?;
    staged.persist(dir.join("state.json")).map_err(failed)?;
    sync_directory(dir).map_err(failed)
}

pub(super) fn save(dir: &Path, state: &UpdateState) -> Result<(), ApplicationError> {
    let mut record = read(dir)?;
    record.state = state.clone();
    write(dir, &record)
}

pub(super) fn claim(dir: &Path, key: &str) -> Result<Option<Event>, ApplicationError> {
    let mut record = read(dir)?;
    if record.notice_claims.contains(key) {
        return Ok(None);
    }
    let Some(pending) = record.state.take_pending() else {
        return Ok(None);
    };
    record.notice_claims.insert(key.to_owned());
    write(dir, &record)?;
    Ok(Some(pending))
}
