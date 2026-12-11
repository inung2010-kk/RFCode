//! G4-C1 fake CLI coordinator unit tests. No real CLI, HOME, Keychain or network.

use super::*;
use crate::test_provider::TestOpener;
use serde_json::{json, Value};
use tokio::sync::mpsc;

fn fixture(scenario: Scenario) -> Rc<Fixture> {
    let connections = Connections::with_presets(Box::new(TestOpener), None, None);
    Fixture::with_scenario(connections, Sessions::new(), scenario)
}

#[test]
fn status_reflects_the_fake_cli_and_caches_false_on_errors() {
    let f = fixture(Scenario::Chatgpt);
    assert_eq!(f.status_value().unwrap(), json!({"signedIn":true,"authMethod":"chatgpt"}));
    assert!(f.state.borrow().signed_in);

    let f = fixture(Scenario::SignedOut);
    assert_eq!(f.status_value().unwrap(), json!({"signedIn":false,"authMethod":"none"}));

    let f = fixture(Scenario::ApiKey);
    let err = f.status_value().unwrap_err();
    assert_eq!(err, HandlerError::Connection("codex_auth_method_unsupported"));
    assert!(!f.state.borrow().signed_in);
}

#[tokio::test]
async fn a_slow_login_ends_with_a_timeout_event() {
    let f = fixture(Scenario::Slow);
    f.login_delay.set(Duration::from_millis(80));
    f.login_timeout.set(Duration::from_millis(5));
    let (tx, mut rx) = mpsc::channel(8);
    let ctx = crate::io::Ctx::fixture_test_ctx(tx);
    tokio::task::LocalSet::new()
        .run_until(async {
            let ack = f.start_login(Some(json!({"kind":"codex_app_server"})), &ctx).unwrap();
            assert!(ack["attemptId"].as_str().is_some_and(|id| id.starts_with("a_")));
            let line = rx.recv().await.unwrap();
            let value: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(value["method"], "_rf/codex/login/ended");
            assert_eq!(value["params"]["ok"], false);
            assert_eq!(value["params"]["code"], "codex_login_timeout");
        })
        .await;
}

#[tokio::test]
async fn cancel_of_a_matching_codex_attempt_is_an_event_but_other_ids_are_no_ops() {
    let f = fixture(Scenario::Slow);
    let (tx, _rx) = mpsc::channel(8);
    let ctx = crate::io::Ctx::fixture_test_ctx(tx);
    tokio::task::LocalSet::new()
        .run_until(async {
            let ack = f.start_login(Some(json!({"kind":"codex_app_server"})), &ctx).unwrap();
            let id = ack["attemptId"].as_str().unwrap().to_owned();
            assert_eq!(
                f.cancel(Kind::CodexAppServer, Some(json!({"attemptId":"a_".to_owned()+&"0".repeat(32)})), &ctx),
                Ok(json!({}))
            );
            assert!(f.state.borrow().attempt.is_some(), "a foreign id must not cancel");
            assert_eq!(f.cancel(Kind::CodexAppServer, Some(json!({"attemptId": id})), &ctx), Ok(json!({})));
            assert!(f.state.borrow().attempt.is_none());
        })
        .await;
}
