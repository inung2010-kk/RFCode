//! G4-C1 fake CLI status coordinator unit tests. No real CLI, HOME, Keychain or network.

use super::*;
use crate::test_provider::TestOpener;
use serde_json::json;
use tokio::sync::mpsc;

fn fixture(scenario: Scenario) -> Rc<Fixture> {
    let connections = Connections::with_presets(Box::new(TestOpener), None, None);
    Fixture::with_scenario(connections, Sessions::new(), scenario)
}

fn ctx() -> Ctx {
    let (tx, _rx) = mpsc::channel(8);
    Ctx::fixture_test_ctx(tx)
}

fn no_login(records: &[RunRecord]) {
    assert!(
        records.iter().all(|record| record.argv.as_slice() != ["login"]),
        "a login child must never start: {records:?}"
    );
}

#[tokio::test]
async fn status_ok_updates_the_cache_and_runs_only_version_then_status() {
    let f = fixture(Scenario::Chatgpt);
    let status = f.status(Some(json!({})), &ctx()).await.unwrap();
    assert_eq!(status, json!({"signedIn":true,"authMethod":"chatgpt"}));
    assert!(f.state.borrow().signed_in);
    let records = f.records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].step, Step::Version);
    assert_eq!(records[0].argv, vec!["--version"]);
    assert_eq!(records[1].step, Step::Status);
    assert_eq!(records[1].argv, vec!["login", "status"]);
    no_login(&records);
}

#[tokio::test]
async fn signed_out_is_a_normal_false_result_and_api_key_is_unsupported() {
    let f = fixture(Scenario::SignedOut);
    assert_eq!(f.status(Some(json!({})), &ctx()).await.unwrap(), json!({"signedIn":false,"authMethod":"none"}));
    assert!(!f.state.borrow().signed_in);
    no_login(&f.records());

    let f = fixture(Scenario::ApiKey);
    assert_eq!(f.status(Some(json!({})), &ctx()).await, Err(HandlerError::Connection("codex_auth_method_unsupported")));
    assert!(!f.state.borrow().signed_in);
    assert_eq!(f.state.borrow().method, Some(AuthMethod::ApiKey));
    assert_eq!(f.records().len(), 2);
    no_login(&f.records());
}

#[tokio::test]
async fn trust_version_and_status_errors_use_fixed_codes_and_never_login() {
    for (scenario, code, runs) in [
        (Scenario::TrustFails, "codex_unsafe", 0),
        (Scenario::BrokenVersion, "codex_version_unsupported", 1),
        (Scenario::VersionMismatch, "codex_version_unsupported", 1),
        (Scenario::BrokenStatus, "codex_unavailable", 2),
        (Scenario::StatusFails, "codex_unavailable", 2),
    ] {
        let f = fixture(scenario);
        let result = f.status(Some(json!({})), &ctx()).await;
        assert_eq!(result, Err(HandlerError::Connection(code)), "{scenario:?}");
        assert!(!f.state.borrow().signed_in, "{scenario:?}");
        let records = f.records();
        assert_eq!(records.len(), runs, "{scenario:?}: {records:?}");
        no_login(&records);
    }
}

#[tokio::test]
async fn status_is_single_flight_and_busy_does_not_change_the_cache() {
    let f = fixture(Scenario::SlowStatus);
    f.set_status_timing(Duration::from_millis(50), Duration::from_millis(500));
    tokio::task::LocalSet::new()
        .run_until(async {
            let first = {
                let f = f.clone();
                let ctx = ctx();
                tokio::task::spawn_local(async move { f.status(Some(json!({})), &ctx).await })
            };
            tokio::time::sleep(Duration::from_millis(10)).await;
            assert_eq!(f.status(Some(json!({})), &ctx()).await, Err(HandlerError::ConnectionBusy));
            assert!(!f.state.borrow().signed_in, "busy must not write the cache");
            let value = first.await.unwrap().unwrap();
            assert_eq!(value, json!({"signedIn":true,"authMethod":"chatgpt"}));
            assert!(f.state.borrow().signed_in);
        })
        .await;
}

#[tokio::test]
async fn claude_login_and_status_share_one_slot() {
    let f = fixture(Scenario::ClaudeSlow);
    f.login_delay.set(Duration::from_millis(200));
    f.login_timeout.set(Duration::from_secs(2));
    tokio::task::LocalSet::new()
        .run_until(async {
            let ack = f.start_login(Some(json!({"kind":"claude_code"})), &ctx()).unwrap();
            let id = ack["attemptId"].as_str().unwrap().to_owned();
            assert_eq!(f.status(Some(json!({})), &ctx()).await, Err(HandlerError::ConnectionBusy));
            assert_eq!(f.cancel(Some(json!({"attemptId": id})), &ctx()), Ok(json!({})));
            assert_eq!(f.status(Some(json!({})), &ctx()).await.unwrap(), json!({"signedIn":false,"authMethod":"none"}));
        })
        .await;

    let f = fixture(Scenario::SlowStatus);
    f.set_status_timing(Duration::from_millis(50), Duration::from_millis(500));
    tokio::task::LocalSet::new()
        .run_until(async {
            let first = {
                let f = f.clone();
                let ctx = ctx();
                tokio::task::spawn_local(async move { f.status(Some(json!({})), &ctx).await })
            };
            tokio::time::sleep(Duration::from_millis(10)).await;
            assert_eq!(f.start_login(Some(json!({"kind":"claude_code"})), &ctx()), Err(HandlerError::ConnectionBusy));
            assert!(first.await.unwrap().is_ok());
            assert!(f.start_login(Some(json!({"kind":"claude_code"})), &ctx()).is_ok());
        })
        .await;
}

#[tokio::test]
async fn disconnect_discards_a_late_status_and_releases_the_slot() {
    let f = fixture(Scenario::SlowStatus);
    f.set_status_timing(Duration::from_millis(50), Duration::from_millis(500));
    tokio::task::LocalSet::new()
        .run_until(async {
            let first = {
                let f = f.clone();
                let ctx = ctx();
                tokio::task::spawn_local(async move { f.status(Some(json!({})), &ctx).await })
            };
            tokio::time::sleep(Duration::from_millis(10)).await;
            f.disconnect(Some(json!({"kind":"codex_app_server"})), &ctx()).await.unwrap();
            assert_eq!(first.await.unwrap(), Err(HandlerError::Connection("codex_unavailable")));
            assert!(!f.state.borrow().signed_in, "the late true must not revive the cache");
            assert!(!f.state.borrow().status_active);
            assert!(f.status(Some(json!({})), &ctx()).await.is_ok());
        })
        .await;
}

#[tokio::test]
async fn capabilities_are_check_only_and_login_is_claude_only() {
    let f = fixture(Scenario::SignedOut);
    let caps = f.capabilities(Some(json!({}))).unwrap();
    let row = |kind: &str| caps["kinds"].as_array().unwrap().iter().find(|row| row["kind"] == kind).unwrap().clone();
    assert_eq!(
        (row("codex_app_server")["canLogin"].as_bool(), row("codex_app_server")["canChat"].as_bool()),
        (Some(false), Some(false))
    );
    assert_eq!(row("claude_code")["canLogin"], true);

    assert_eq!(
        f.start_login(Some(json!({"kind":"codex_app_server"})), &ctx()),
        Err(HandlerError::InvalidParamsCode("invalid_params"))
    );
    assert_eq!(
        f.set(Some(json!({"kind":"codex_app_server","params":{}})), &ctx()).await,
        Err(HandlerError::Connection("codex_signin_required"))
    );
    f.scenario.set(Scenario::Chatgpt);
    let _ = f.status(Some(json!({})), &ctx()).await.unwrap();
    assert_eq!(
        f.set(Some(json!({"kind":"codex_app_server","params":{}})), &ctx()).await,
        Err(HandlerError::Connection("unsupported"))
    );
}

#[tokio::test]
async fn disconnect_after_a_true_cache_discards_a_late_true() {
    let f = fixture(Scenario::Chatgpt);
    assert!(f.status(Some(json!({})), &ctx()).await.is_ok());
    assert!(f.state.borrow().signed_in);
    f.scenario.set(Scenario::SlowStatus);
    f.set_status_timing(Duration::from_millis(50), Duration::from_millis(500));
    tokio::task::LocalSet::new()
        .run_until(async {
            let first = {
                let f = f.clone();
                let ctx = ctx();
                tokio::task::spawn_local(async move { f.status(Some(json!({})), &ctx).await })
            };
            tokio::time::sleep(Duration::from_millis(10)).await;
            f.disconnect(Some(json!({"kind":"codex_app_server"})), &ctx()).await.unwrap();
            assert!(!f.state.borrow().signed_in, "Disconnect clears the old true");
            assert_eq!(first.await.unwrap(), Err(HandlerError::Connection("codex_unavailable")));
            assert!(!f.state.borrow().signed_in, "the late true must not revive the cache");
        })
        .await;
}

#[tokio::test]
async fn busy_status_keeps_a_true_cache() {
    let f = fixture(Scenario::Chatgpt);
    assert!(f.status(Some(json!({})), &ctx()).await.is_ok());
    assert!(f.state.borrow().signed_in);
    f.scenario.set(Scenario::SlowStatus);
    f.set_status_timing(Duration::from_millis(50), Duration::from_millis(500));
    tokio::task::LocalSet::new()
        .run_until(async {
            let first = {
                let f = f.clone();
                let ctx = ctx();
                tokio::task::spawn_local(async move { f.status(Some(json!({})), &ctx).await })
            };
            tokio::time::sleep(Duration::from_millis(10)).await;
            assert_eq!(f.status(Some(json!({})), &ctx()).await, Err(HandlerError::ConnectionBusy));
            assert!(f.state.borrow().signed_in, "busy must not clear a true cache");
            assert!(first.await.unwrap().is_ok());
            assert!(f.state.borrow().signed_in);
        })
        .await;
}

#[tokio::test]
async fn folderless_fixture_status_is_project_required_before_the_slot() {
    let connections = Connections::with_presets(Box::new(TestOpener), None, None);
    let f = Fixture::with_workspace(connections, Sessions::new(), Scenario::Chatgpt, None);
    tokio::task::LocalSet::new()
        .run_until(async {
            assert_eq!(
                f.status(Some(json!({})), &ctx()).await,
                Err(HandlerError::Connection("codex_project_required"))
            );
            assert!(f.records().is_empty(), "the runner must not start");
            assert!(!f.state.borrow().status_active, "the slot must not be taken");

            let ack = f.start_login(Some(json!({"kind":"claude_code"})), &ctx()).unwrap();
            let id = ack["attemptId"].as_str().unwrap().to_owned();
            assert_eq!(
                f.status(Some(json!({})), &ctx()).await,
                Err(HandlerError::Connection("codex_project_required")),
                "the folder guard runs before the shared slot"
            );
            assert!(f.state.borrow().attempt.is_some(), "the Claude attempt is untouched");
            assert_eq!(f.cancel(Some(json!({"attemptId": id})), &ctx()), Ok(json!({})));
        })
        .await;
}
