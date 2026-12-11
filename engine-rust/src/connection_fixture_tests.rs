// G4-C1 fixture internals that the wire tests cannot inject: a SecretStore failure and a partial
// signOut. Synthetic canary only.

use super::*;
use crate::test_provider::TestOpener;
use tokio::sync::mpsc;

fn fixture() -> Rc<Fixture> {
    let connections = Connections::with_presets(Box::new(TestOpener), None, None);
    Fixture::new(connections, Sessions::new())
}

fn account(local_id: &str, signed_in: bool) -> Account {
    Account {
        local_id: local_id.to_owned(),
        label: "Test account".to_owned(),
        email: "test@example.invalid".to_owned(),
        plan_enabled: true,
        signed_in,
    }
}

#[test]
fn a_secret_store_failure_does_not_create_a_signed_in_account() {
    let f = fixture();
    let (cancel, _rx) = watch::channel(false);
    {
        let mut state = f.state.borrow_mut();
        state.generation = 1;
        state.attempt = Some(Attempt {
            id: format!("a_{}", "b".repeat(32)),
            kind: Kind::CodexAppServer,
            local_id: None,
            generation: 1,
            cancel,
        });
    }
    f.fail_next_put();
    let events = f.complete(&format!("a_{}", "b".repeat(32)), 1).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "_rf/chatgpt/login/ended");
    assert_eq!(events[0].1["ok"], false);
    assert_eq!(events[0].1["code"], "chatgpt_storage_failed");
    assert!(f.state.borrow().accounts.is_empty());
}

#[tokio::test]
async fn a_login_timeout_ends_with_a_fixed_code() {
    let f = fixture();
    f.login_delay.set(Duration::from_millis(80));
    f.login_timeout.set(Duration::from_millis(5));
    let (tx, mut rx) = mpsc::channel(8);
    let ctx = crate::io::Ctx::fixture_test_ctx(tx);
    tokio::task::LocalSet::new()
        .run_until(async {
            let ack = f.start_login(Some(json!({"kind": "claude_code"})), &ctx).unwrap();
            assert!(ack["attemptId"].as_str().is_some_and(|id| id.starts_with("a_")));
            let line = rx.recv().await.unwrap();
            let value: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(value["method"], "_rf/claude/login/ended");
            assert_eq!(value["params"]["ok"], false);
            assert_eq!(value["params"]["code"], "claude_code_login_timeout");
        })
        .await;
}

#[tokio::test]
async fn a_local_delete_failure_keeps_the_account_signed_out() {
    let f = fixture();
    let local = "11111111-2222-4333-8444-555555555555";
    f.state.borrow_mut().accounts.push(account(local, true));
    f.store.put(local, Zeroizing::new(SECRET_CANARY.to_owned())).unwrap();
    assert!(f.store_has(local));
    f.fail_next_delete();
    let (tx, _rx) = mpsc::channel(8);
    let ctx = crate::io::Ctx::fixture_test_ctx(tx);
    let value = f.accounts("_rf/chatgpt/accounts/signOut", Some(json!({"localId": local})), &ctx).await.unwrap();
    assert_eq!(value, json!({"remoteRevoked": true, "localDeleted": false}));
    let state = f.state.borrow();
    let row = state.accounts.iter().find(|account| account.local_id == local).unwrap();
    assert!(!row.signed_in);
    assert!(f.store_has(local), "a failed delete must not pretend the secret is gone");
}

#[tokio::test]
async fn a_successful_sign_out_keeps_metadata_but_blocks_chat() {
    let f = fixture();
    let local = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    f.state.borrow_mut().accounts.push(account(local, true));
    f.state.borrow_mut().active_local = Some(local.to_owned());
    f.store.put(local, Zeroizing::new(SECRET_CANARY.to_owned())).unwrap();
    let (tx, _rx) = mpsc::channel(8);
    let ctx = crate::io::Ctx::fixture_test_ctx(tx);
    let value = f.accounts("_rf/chatgpt/accounts/signOut", Some(json!({"localId": local})), &ctx).await.unwrap();
    assert_eq!(value, json!({"remoteRevoked": true, "localDeleted": true}));
    let state = f.state.borrow();
    assert!(!state.accounts.iter().find(|account| account.local_id == local).unwrap().signed_in);
    assert!(state.active_local.is_none());
    assert!(!f.store_has(local));
}
