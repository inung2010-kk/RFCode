//! ChatGPT account metadata and the per-account lock (ADR-0003 §4.2, §5.4; C5).
//!
//! `chatgpt/accounts.json` under the engine data folder: no secret, 0600, written as a fresh temp
//! file + `rename`, so a reader sees the old file or the new one, never half. A read-modify-write
//! holds `chatgpt/accounts.lock`, so two engines cannot lose each other's update.
//!
//! `lock_account` is §5.4's serialisation: an in-engine `tokio::sync::Mutex`, then an exclusive
//! `flock` on `chatgpt/locks/<local_id>.lock`, 10 seconds at most. The kernel drops the `flock`
//! when its holder dies, so a crash never leaves an account locked. Errors are codes only.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// §5.4: how long a caller waits for an account.
pub const LOCK_WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreError {
    Io,
    /// The file is there but is not ours to read (cut short, edited). Left as it is.
    Corrupt,
    LockTimeout,
    /// A `local_id` that is not a plain file name.
    InvalidId,
}

/// §5.4 rotation marks. `pid` and `started_at` name the owner (an engine run).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum RefreshState {
    InFlight { pid: u32, started_at: u64 },
    Pending { pid: u32, started_at: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub local_id: String,
    pub label: String,
    pub email: Option<String>,
    pub sub: String,
    pub client_id: String,
    pub plan_enabled: bool,
    pub signed_in: bool,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_state: Option<RefreshState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accounts {
    /// `ext_agent_host_id` (§3.1): made once per install.
    pub host_id: String,
    pub accounts: Vec<Account>,
    pub active_local_id: Option<String>,
}

impl Accounts {
    pub fn get_mut(&mut self, local_id: &str) -> Option<&mut Account> {
        self.accounts.iter_mut().find(|a| a.local_id == local_id)
    }
}

/// Held while an account's tokens are read, refreshed, saved or signed out. Drop to release.
#[derive(Debug)]
pub struct AccountGuard {
    _file: File,
    _inner: tokio::sync::OwnedMutexGuard<()>,
}

#[derive(Debug)]
pub struct Store {
    dir: PathBuf,
    inner: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Store {
    /// `engine_dir` is the engine data folder; everything goes under its `chatgpt/`.
    pub fn at(engine_dir: &Path) -> Self {
        Self { dir: engine_dir.join("chatgpt"), inner: Mutex::default() }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("accounts.json")
    }

    /// The file as it is. `None`: no file yet.
    pub fn read(&self) -> Result<Option<Accounts>, StoreError> {
        match std::fs::read(self.file()) {
            Ok(b) => serde_json::from_slice(&b).map(Some).map_err(|_| StoreError::Corrupt),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err(StoreError::Io),
        }
    }

    /// Read, change, write back, all under the file lock. A missing file starts with a new host ID;
    /// a corrupt one is never overwritten. `f`'s result is returned once the write is done.
    pub fn update<T>(&self, f: impl FnOnce(&mut Accounts) -> T) -> Result<T, StoreError> {
        mkdir(&self.dir)?;
        let _lock = lock_file(&self.dir.join("accounts.lock"), LOCK_WAIT)?;
        let mut a = match self.read()? {
            Some(a) => a,
            None => Accounts { host_id: new_host_id()?, accounts: vec![], active_local_id: None },
        };
        let out = f(&mut a);
        let text = serde_json::to_vec_pretty(&a).map_err(|_| StoreError::Io)?;
        write_private(&self.file(), &text).map_err(|_| StoreError::Io)?;
        Ok(out)
    }

    /// §5.4: this engine's mutex for the account, then the cross-process `flock`, both within `wait`.
    pub async fn lock_account(&self, local_id: &str, wait: Duration) -> Result<AccountGuard, StoreError> {
        if !plain_id(local_id) {
            return Err(StoreError::InvalidId);
        }
        let end = Instant::now() + wait;
        let m = self.inner.lock().map_err(|_| StoreError::Io)?.entry(local_id.to_owned()).or_default().clone();
        let inner = tokio::time::timeout(wait, m.lock_owned()).await.map_err(|_| StoreError::LockTimeout)?;
        let locks = self.dir.join("locks");
        mkdir(&locks)?;
        let file = open_lock(&locks.join(format!("{local_id}.lock")))?;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(AccountGuard { _file: file, _inner: inner }),
                Err(TryLockError::WouldBlock) if Instant::now() < end => tokio::time::sleep(POLL).await,
                Err(TryLockError::WouldBlock) => return Err(StoreError::LockTimeout),
                Err(TryLockError::Error(_)) => return Err(StoreError::Io),
            }
        }
    }
}

/// Letters, digits and `-`, 1..=64: a file name with no way out of `locks/`.
fn plain_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn mkdir(dir: &Path) -> Result<(), StoreError> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|_| StoreError::Io)
}

fn open_lock(path: &Path) -> Result<File, StoreError> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(|_| StoreError::Io)
}

/// The file lock for a short read-modify-write, waiting at most `wait`.
fn lock_file(path: &Path, wait: Duration) -> Result<File, StoreError> {
    let file = open_lock(path)?;
    let end = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < end => std::thread::sleep(POLL),
            Err(TryLockError::WouldBlock) => return Err(StoreError::LockTimeout),
            Err(TryLockError::Error(_)) => return Err(StoreError::Io),
        }
    }
}

/// A fresh 0600 temp file every time (a planted link is not followed), synced, then renamed over.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::remove_file(&tmp).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) })?;
    let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// `urn:uuid:<v4>`.
fn new_host_id() -> Result<String, StoreError> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| StoreError::Io)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("urn:uuid:{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
}
