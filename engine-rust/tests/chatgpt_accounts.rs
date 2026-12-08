//! ADR-0003 §4.2 / §5.4 (C5): accounts.json written whole and private, updates that two engines
//! cannot lose, a corrupt file left alone, and the per-account lock with its 10-second limit.
#![cfg(unix)]

use rf_engine::auth::accounts::{Account, RefreshState, Store, StoreError, LOCK_WAIT};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{fs, thread};

/// A per-run folder, removed when the test ends (pass or panic) so runs do not pile up
/// (GUARD3 #132 L2).
struct Tmp(PathBuf);

impl std::ops::Deref for Tmp {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Tmp {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("acc-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    Tmp(d)
}

fn account(local_id: &str) -> Account {
    Account {
        local_id: local_id.into(),
        label: "Work".into(),
        email: Some("a@example.test".into()),
        sub: "user-sub".into(),
        client_id: "oaiapp_test1".into(),
        plan_enabled: true,
        signed_in: true,
        created_at: 1_700_000_000,
        refresh_state: None,
    }
}

fn mode(p: &std::path::Path) -> u32 {
    fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn first_update_makes_a_private_file_with_a_v4_host_id() {
    let d = dir("first");
    let s = Store::at(&d);
    assert_eq!(s.read(), Ok(None));
    s.update(|a| a.accounts.push(account("a1"))).unwrap();
    let a = s.read().unwrap().unwrap();
    for n in 0..16 {
        let od = dir(&format!("first{n}"));
        let other = Store::at(&od);
        let h = other.update(|a| a.host_id.clone()).unwrap();
        let id = h.strip_prefix("urn:uuid:").unwrap();
        assert_eq!((id.len(), &id[14..15]), (36, "4"), "{id}");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"), "{id}");
        assert_ne!(h, a.host_id);
    }
    assert_eq!(a.accounts, vec![account("a1")]);
    assert_eq!((mode(&d.join("chatgpt")), mode(&d.join("chatgpt/accounts.json"))), (0o700, 0o600));
    // The host ID is made once.
    s.update(|a| a.active_local_id = Some("a1".into())).unwrap();
    assert_eq!(s.read().unwrap().unwrap().host_id, a.host_id);
    assert!(!d.join("chatgpt/accounts.tmp").exists());
}

#[test]
fn refresh_marks_round_trip_and_vanish_when_cleared() {
    let d = dir("marks");
    let s = Store::at(&d);
    s.update(|a| a.accounts.push(account("a1"))).unwrap();
    for mark in [RefreshState::InFlight { pid: 42, started_at: 7 }, RefreshState::Pending { pid: 42, started_at: 7 }] {
        s.update(|a| a.get_mut("a1").unwrap().refresh_state = Some(mark)).unwrap();
        assert_eq!(s.read().unwrap().unwrap().accounts[0].refresh_state, Some(mark));
    }
    let text = fs::read_to_string(d.join("chatgpt/accounts.json")).unwrap();
    assert!(text.contains(r#""state": "pending""#), "{text}");
    s.update(|a| a.get_mut("a1").unwrap().refresh_state = None).unwrap();
    assert!(!fs::read_to_string(d.join("chatgpt/accounts.json")).unwrap().contains("refresh_state"));
}

/// Eight "engines" (each its own `Store`, so its own lock file handle) add 25 accounts each.
#[test]
fn concurrent_updates_from_separate_stores_lose_nothing() {
    let d = dir("race");
    Store::at(&d).update(|a| a.accounts.push(account("seed"))).unwrap();
    let hs: Vec<_> = (0..8)
        .map(|t| {
            let d = d.clone();
            thread::spawn(move || {
                let s = Store::at(&d);
                for i in 0..25 {
                    s.update(|a| a.accounts.push(account(&format!("t{t}-{i}")))).unwrap();
                }
            })
        })
        .collect();
    // A reader in the middle always sees a whole file: never half, never none.
    let s = Store::at(&d);
    for _ in 0..500 {
        assert!(matches!(s.read(), Ok(Some(_))));
    }
    hs.into_iter().for_each(|h| h.join().unwrap());
    let a = s.read().unwrap().unwrap();
    assert_eq!(a.accounts.len(), 201);
    let mut ids: Vec<_> = a.accounts.iter().map(|x| x.local_id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 201);
}

#[test]
fn a_cut_short_or_foreign_file_is_corrupt_and_left_as_it_is() {
    let d = dir("cut");
    let s = Store::at(&d);
    s.update(|a| a.accounts.push(account("a1"))).unwrap();
    let f = d.join("chatgpt/accounts.json");
    let whole = fs::read(&f).unwrap();
    for bad in [
        whole[..whole.len() / 2].to_vec(),
        b"{}".to_vec(),
        br#"{"host_id":"x","accounts":[],"active_local_id":null,"extra":1}"#.to_vec(),
    ] {
        fs::write(&f, &bad).unwrap();
        assert_eq!(s.read(), Err(StoreError::Corrupt));
        assert_eq!(s.update(|a| a.accounts.clear()), Err(StoreError::Corrupt));
        assert_eq!(fs::read(&f).unwrap(), bad);
    }
    // A temp file left by a crash does not count.
    fs::write(&f, &whole).unwrap();
    fs::write(d.join("chatgpt/accounts.tmp"), b"{").unwrap();
    assert_eq!(s.read().unwrap().unwrap().accounts.len(), 1);
    s.update(|_| ()).unwrap();
    assert_eq!(mode(&f), 0o600);
}

#[tokio::test]
async fn the_account_lock_serialises_engines_and_times_out() {
    let d = dir("lock");
    let (one, two) = (Store::at(&d), Store::at(&d));
    assert_eq!(LOCK_WAIT, Duration::from_secs(10));
    let held = one.lock_account("a1", LOCK_WAIT).await.unwrap();
    assert_eq!(mode(&d.join("chatgpt/locks/a1.lock")), 0o600);
    // Another engine (flock) and this engine (mutex) both wait it out, then give up.
    for s in [&two, &one] {
        let t = Instant::now();
        assert_eq!(s.lock_account("a1", Duration::from_millis(500)).await.map(|_| ()), Err(StoreError::LockTimeout));
        // Tight upper bound: a wait of twice the limit fails here (GUARD3 #132 L1).
        assert!(t.elapsed() >= Duration::from_millis(500) && t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    }
    // Other accounts are not held up.
    drop(two.lock_account("b2", Duration::from_millis(300)).await.unwrap());
    drop(held);
    drop(two.lock_account("a1", Duration::from_millis(300)).await.unwrap());
    drop(one.lock_account("a1", Duration::from_millis(300)).await.unwrap());
}

#[tokio::test]
async fn a_waiter_gets_the_lock_once_it_is_released() {
    let d = dir("handoff");
    let two = Arc::new(Store::at(&d));
    let held = Store::at(&d).lock_account("a1", LOCK_WAIT).await.unwrap();
    let t = Instant::now();
    let waiter = thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async { two.lock_account("a1", Duration::from_secs(5)).await.map(|_| Instant::now()) })
    });
    thread::sleep(Duration::from_millis(200));
    drop(held);
    let got = waiter.join().unwrap().unwrap();
    assert!(got.duration_since(t) >= Duration::from_millis(200) && got.duration_since(t) < Duration::from_secs(2));
}

#[tokio::test]
async fn local_ids_cannot_leave_the_lock_folder() {
    let d = dir("ids");
    let s = Store::at(&d);
    for id in ["", "../a1", "a/b", ".", "a1.lock", &"a".repeat(65)] {
        assert_eq!(s.lock_account(id, LOCK_WAIT).await.map(|_| ()), Err(StoreError::InvalidId), "{id}");
    }
}

/// Another process holds the lock and dies without letting go: the kernel releases it.
#[tokio::test]
async fn a_killed_holder_does_not_leave_the_account_locked() {
    if let Some(d) = std::env::var_os("RF_ACC_HOLD") {
        let _held = Store::at(std::path::Path::new(&d)).lock_account("a1", LOCK_WAIT).await.unwrap();
        fs::write(PathBuf::from(&d).join("held"), b"").unwrap();
        thread::sleep(Duration::from_secs(20));
        return;
    }
    let d = dir("killed");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_killed_holder_does_not_leave_the_account_locked", "--nocapture"])
        .env("RF_ACC_HOLD", &*d)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let t = Instant::now();
    while !d.join("held").exists() {
        assert!(t.elapsed() < Duration::from_secs(20), "the holder never took the lock");
        thread::sleep(Duration::from_millis(20));
    }
    let s = Store::at(&d);
    assert_eq!(s.lock_account("a1", Duration::from_millis(200)).await.map(|_| ()), Err(StoreError::LockTimeout));
    child.kill().unwrap();
    child.wait().unwrap();
    drop(s.lock_account("a1", Duration::from_secs(2)).await.unwrap());
}

/// Non-leak column (C5): accounts.json never holds a token. After every kind of write the file has
/// no synthetic token and only the allowed keys; a file that carries a token field is refused
/// (GUARD3 #132 M1).
#[test]
fn accounts_json_holds_no_token_and_only_known_keys() {
    const TOKEN: &str = "rfct_synthetic_access_0123456789";
    let d = dir("noleak");
    let s = Store::at(&d);
    let mut a1 = account("a1");
    a1.refresh_state = Some(RefreshState::Pending { pid: 1, started_at: 2 });
    // Tokens live beside the store in the same process (as C3/C6 will hold them); none may be written.
    let held = (TOKEN.to_string(), format!("Bearer {TOKEN}"));
    s.update(|a| {
        a.accounts.push(a1);
        a.accounts.push(account("a2"));
        a.active_local_id = Some("a1".into());
    })
    .unwrap();
    let f = d.join("chatgpt/accounts.json");
    let text = fs::read_to_string(&f).unwrap();
    assert!(!text.contains("rfct_") && !text.contains(&held.0) && !text.contains(&held.1), "{text}");
    let top = ["host_id", "accounts", "active_local_id"];
    let acct =
        ["local_id", "label", "email", "sub", "client_id", "plan_enabled", "signed_in", "created_at", "refresh_state"];
    let mark = ["state", "pid", "started_at"];
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let keys = |o: &serde_json::Value| o.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert!(keys(&v).iter().all(|k| top.contains(&k.as_str())), "{v}");
    for a in v["accounts"].as_array().unwrap() {
        assert!(keys(a).iter().all(|k| acct.contains(&k.as_str())), "{a}");
        if let Some(m) = a.get("refresh_state") {
            assert!(keys(m).iter().all(|k| mark.contains(&k.as_str())), "{m}");
        }
    }
    for k in ["access_token", "refresh_token", "id_token"] {
        let mut bad = v.clone();
        bad["accounts"][0][k] = serde_json::Value::from(TOKEN);
        fs::write(&f, bad.to_string()).unwrap();
        assert_eq!(s.read(), Err(StoreError::Corrupt), "{k}");
    }
}
