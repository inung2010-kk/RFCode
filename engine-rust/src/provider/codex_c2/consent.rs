//! RF-owned consent storage only. The caller supplies RF's private state directory, never CODEX_HOME.
use super::{supported_tuple, wire::parse_strict_value, ConsentTuple, Engine, Error};
use crate::io::HandlerError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
const MAX_BYTES: u64 = 8192;
const NAME: &str = "codex-c2-consent.json";
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    tuple: ConsentTuple,
    accepted: bool,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CommitOutcome {
    Durable,
    PublishedUncertain,
}
pub struct ConsentStore {
    directory: PathBuf,
    uncertain: std::cell::Cell<bool>,
    #[cfg(test)]
    sync_failure: std::cell::Cell<bool>,
}
impl ConsentStore {
    /// No fallback to HOME, no directory creation/search, no Codex settings or auth reads.
    pub fn new(rf_state_directory: &Path) -> Result<Self, Error> {
        let m = fs::symlink_metadata(rf_state_directory).map_err(|_| Error::ConsentRequired)?;
        if !rf_state_directory.is_absolute() || !m.is_dir() || m.mode() & 0o077 != 0 {
            return Err(Error::ConsentRequired);
        }
        Ok(Self {
            directory: rf_state_directory.into(),
            uncertain: std::cell::Cell::new(false),
            #[cfg(test)]
            sync_failure: std::cell::Cell::new(false),
        })
    }
    pub fn accepted(&self, expected: &ConsentTuple) -> bool {
        !self.uncertain.get()
            && self.load().is_ok_and(|r| r.accepted && r.tuple == *expected)
            && self.sync_directory().is_ok()
    }
    fn load(&self) -> Result<Record, Error> {
        let path = self.directory.join(NAME);
        let before = fs::symlink_metadata(&path).map_err(|_| Error::ConsentRequired)?;
        if !before.is_file() || before.len() > MAX_BYTES || before.mode() & 0o077 != 0 {
            return Err(Error::ConsentRequired);
        }
        let f = File::open(&path).map_err(|_| Error::ConsentRequired)?;
        let opened = f.metadata().map_err(|_| Error::ConsentRequired)?;
        // Check opened identity before any contents are read; a raced symlink cannot substitute
        // an unrelated file. No user-supplied path is interpreted as a consent path.
        if !opened.is_file() || before.dev() != opened.dev() || before.ino() != opened.ino() {
            return Err(Error::ConsentRequired);
        }
        let mut bytes = String::new();
        f.take(MAX_BYTES + 1).read_to_string(&mut bytes).map_err(|_| Error::ConsentRequired)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Error::ConsentRequired);
        }
        let v = parse_strict_value(&bytes).map_err(|_| Error::ConsentRequired)?;
        serde_json::from_value(v).map_err(|_| Error::ConsentRequired)
    }
    /// Explicit Continue / Keep disabled, or revocation. Atomic visibility is separate from durability.
    /// Pre-publication failures return Err. A published record with failed dirsync returns
    /// PublishedUncertain, never an admission success. This instance stays disabled until
    /// a subsequent durable set. A reopened store must sync the directory before admission.
    pub fn set(&self, tuple: &ConsentTuple, accepted: bool) -> Result<CommitOutcome, Error> {
        self.uncertain.set(true);
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| Error::ConsentRequired)?;
        let temp = self.directory.join(format!(".consent-{:x}", u128::from_ne_bytes(nonce)));
        let record = Record { tuple: tuple.clone(), accepted };
        let bytes = serde_json::to_vec(&record).map_err(|_| Error::ConsentRequired)?;
        let result = (|| {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)
                .map_err(|_| Error::ConsentRequired)?;
            f.write_all(&bytes)
                .and_then(|()| f.write_all(b"\n"))
                .and_then(|()| f.sync_all())
                .map_err(|_| Error::ConsentRequired)?;
            fs::rename(&temp, self.directory.join(NAME)).map_err(|_| Error::ConsentRequired)?;
            if self.sync_directory().is_err() {
                return Ok(CommitOutcome::PublishedUncertain);
            }
            self.uncertain.set(false);
            Ok(CommitOutcome::Durable)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }
    /// Unregistered consent/set handler. The live dispatcher remains untouched and the
    /// production path stays closed until supported_tuple() contains the canonical digest.
    pub fn handle_set(&self, params: Value, active: Option<&mut Engine>, now: u64) -> Result<Value, HandlerError> {
        self.handle_set_expected(params, supported_tuple().as_ref(), active, now)
    }
    fn handle_set_expected(
        &self,
        params: Value,
        expected: Option<&ConsentTuple>,
        mut active: Option<&mut Engine>,
        now: u64,
    ) -> Result<Value, HandlerError> {
        let request: Record = serde_json::from_value(params)
            .map_err(|_| HandlerError::InvalidParamsCode("codex_protocol_incompatible"))?;
        let Some(expected) = expected else {
            return Err(HandlerError::Connection("codex_version_unsupported"));
        };
        if request.tuple != *expected {
            return Err(HandlerError::Connection("codex_consent_required"));
        }
        if !request.accepted {
            block_active(active.as_deref_mut(), now);
        }
        match self.set(&request.tuple, request.accepted) {
            Ok(CommitOutcome::Durable) => Ok(json!({"tuple":request.tuple,"accepted":request.accepted})),
            Ok(CommitOutcome::PublishedUncertain) | Err(_) => {
                block_active(active, now);
                Err(HandlerError::Connection("codex_consent_required"))
            }
        }
    }
    #[cfg(test)]
    pub(super) fn handle_set_synthetic(
        &self,
        params: Value,
        expected: &ConsentTuple,
        active: Option<&mut Engine>,
        now: u64,
    ) -> Result<Value, HandlerError> {
        self.handle_set_expected(params, Some(expected), active, now)
    }
    fn sync_directory(&self) -> Result<(), Error> {
        #[cfg(test)]
        if self.sync_failure.get() {
            return Err(Error::ConsentRequired);
        }
        File::open(&self.directory).and_then(|f| f.sync_all()).map_err(|_| Error::ConsentRequired)
    }
    #[cfg(test)]
    pub(super) fn inject_directory_sync_failure(&self, fail: bool) {
        self.sync_failure.set(fail);
    }
}

// Block Send even when the clock/cleanup path itself fails. Revocation and uncertain
// persistence cannot be promoted into a fresh admission by this connection generation.
fn block_active(active: Option<&mut Engine>, now: u64) {
    if let Some(engine) = active {
        engine.auth_valid = false;
        if let Err(error) = engine.stop(now) {
            let _ = engine.report_and_stop(error, now);
        }
    }
}
