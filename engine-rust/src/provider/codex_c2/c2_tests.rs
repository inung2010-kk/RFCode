use super::approval::{COMMAND, FILE, INPUT, MCP, PERMISSIONS};
use super::*;
use std::collections::VecDeque;
use std::time::Duration;

fn sample(key: &str) -> Value {
    serde_json::from_str::<Value>(include_str!("fixtures/synthetic-samples.json")).unwrap()[key].clone()
}
fn drain(e: &mut Engine) -> Vec<Action> {
    std::iter::from_fn(|| e.next_action()).collect()
}
fn wires(a: &[Action]) -> Vec<Value> {
    a.iter()
        .filter_map(|a| match a {
            Action::Wire { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect()
}
fn send(e: &mut Engine, v: Value, now: u64) {
    e.receive(e.generation(), &serde_json::to_vec(&v).unwrap(), now).unwrap();
}
fn new() -> Engine {
    Engine::create(41, "s_00000000000000000000000000000000", "/synthetic/project", None, 0).unwrap()
}
fn ready() -> Engine {
    let mut e = new();
    let init = wires(&drain(&mut e)).remove(0);
    send(&mut e, json!({"id":init["id"],"result":sample("InitializeResponse")}), 0);
    let thread = wires(&drain(&mut e)).into_iter().find(|v| v["method"] == "thread/start").unwrap();
    send(&mut e, json!({"id":thread["id"],"result":sample("ThreadStartResponse")}), 0);
    drain(&mut e);
    e
}
fn active() -> Engine {
    let mut e = ready();
    e.start_turn("root", json!([{"type":"text","text":"synthetic","text_elements":[]}]), 0).unwrap();
    let call = wires(&drain(&mut e)).remove(0);
    send(&mut e, json!({"id":call["id"],"result":sample("TurnStartResponse")}), 0);
    drain(&mut e);
    e
}
fn params(thread: &str) -> Value {
    json!({"threadId":thread,"turnId":"turn-root","itemId":"item","startedAtMs":0,"kind":"command","command":"echo synthetic","cwd":"/outside/project"})
}
fn req(id: Value, method: &str, p: Value) -> Value {
    json!({"id":id,"method":method,"params":p})
}
fn key(id: Value) -> RequestKey {
    RequestKey { generation: 41, id: RpcId::parse(&id).unwrap() }
}
fn delta(thread: &str) -> Value {
    json!({"method":"item/agentMessage/delta","params":{"threadId":thread,"turnId":"turn-root","itemId":"message","delta":"hello"}})
}
fn turn(thread: &str, id: &str, status: &str) -> Value {
    json!({"method":if status=="inProgress"{"turn/started"}else{"turn/completed"},"params":{"threadId":thread,"turn":{"id":id,"status":status,"items":[]}}})
}

#[test]
fn t16_fixed_argv_client_and_no_policy_overrides() {
    assert_eq!(ARGV, ["app-server", "--listen", "stdio://"]);
    let mut e = new();
    let a = wires(&drain(&mut e)).remove(0);
    assert_eq!(a["params"]["clientInfo"]["name"], "roadfinancial_rfcode");
    assert_eq!(a["params"]["capabilities"], json!({"experimentalApi":true,"requiredHumanApproval":true}));
    send(&mut e, json!({"id":a["id"],"result":sample("InitializeResponse")}), 0);
    let a = wires(&drain(&mut e));
    assert_eq!(a[0], json!({"method":"initialized"}));
    assert_eq!(a[1]["params"], json!({"cwd":"/synthetic/project"}));
}
#[test]
fn t16_full_access_never_and_auto_reviewer_are_information() {
    let mut e = ready();
    assert_eq!(e.phase(), Phase::Ready);
    // Startup sample is never + dangerFullAccess, not rejected against RF policy.
    e.start_turn("root", json!([{"type":"text","text":"x","text_elements":[]}]), 0).unwrap();
    let out = wires(&drain(&mut e));
    assert_eq!(out[0]["params"].as_object().unwrap().len(), 2);
    assert_eq!(out[0]["params"]["threadId"], "root");
}
#[test]
fn t16_opaque_synthetic_env_absent_empty_custom() {
    for values in [
        vec![],
        vec![("HOME".into(), "".into())],
        vec![
            ("HOME".into(), "/fake/a/../b".into()),
            ("CODEX_HOME".into(), "~literal/../x".into()),
            ("HOOK_CANARY".into(), "keep".into()),
        ],
    ] {
        let env = LauncherEnvironment::synthetic(9, values.clone());
        assert_eq!(env.values, values);
        assert_eq!(env.generation(), 9);
    }
}
#[test]
fn t22_placeholder_closes_production_even_with_synthetic_consent() {
    let env = LauncherEnvironment::synthetic(41, vec![]);
    let tuple = ConsentTuple::expected("0".repeat(64).as_str());
    let proof = crate::connection::Unlocked::for_tests(crate::connection::Kind::CodexAppServer);
    assert!(CANONICAL_SCHEMA_SHA256.is_none());
    assert!(matches!(
        LaunchGate::verify(
            &proof,
            PinnedArtifact {
                version: CLI_VERSION,
                os: std::env::consts::OS,
                arch: std::env::consts::ARCH,
                schema_bytes: b"fake"
            },
            &tuple,
            41,
            &env,
            true
        ),
        Err(Error::Disabled)
    ));
}
#[test]
fn t21_consent_tuple_exact_and_old_profile_rejected() {
    let t = ConsentTuple::expected("abc");
    assert_eq!(t.connection_contract_sha256, CONTRACT_SHA256);
    let mut v = serde_json::to_value(t).unwrap();
    v["profileSha256"] = json!("old");
    assert!(serde_json::from_value::<ConsentTuple>(v).is_err());
    assert!(ConsentTuple::expected("abc") != ConsentTuple::expected("changed"));
}
#[test]
fn t17_offered_command_order_and_exact_amendments() {
    let mut p = params("root");
    let ds = json!(["acceptForSession",{"acceptWithExecpolicyAmendment":{"execpolicy_amendment":["git","status"]}},{"applyNetworkPolicyAmendment":{"network_policy_amendment":{"host":"x.example","action":"deny"}}},"decline","cancel","accept"]);
    p["availableDecisions"] = ds.clone();
    let menu = approval::menu(COMMAND, &p).unwrap();
    assert_eq!(menu.choices.len(), 6);
    for (i, d) in ds.as_array().unwrap().iter().enumerate() {
        assert_eq!(menu.choices[i].response, json!({"decision":d}));
    }
}
#[test]
fn t17_additional_permissions_fallback() {
    let mut p = params("root");
    p["additionalPermissions"] = json!({"network":{"enabled":true}});
    let m = approval::menu(COMMAND, &p).unwrap();
    assert_eq!(
        m.choices.iter().map(|c| c.response.clone()).collect::<Vec<_>>(),
        vec![json!({"decision":"accept"}), json!({"decision":"cancel"})]
    );
}
#[test]
fn t17_network_fallback_first_allow_only() {
    let mut p = params("root");
    p["networkApprovalContext"] = json!({"host":"a","protocol":"https"});
    p["proposedNetworkPolicyAmendments"] =
        json!([{"host":"d","action":"deny"},{"host":"a","action":"allow"},{"host":"b","action":"allow"}]);
    let m = approval::menu(COMMAND, &p).unwrap();
    assert_eq!(m.choices.len(), 4);
    assert_eq!(
        m.choices[2].response["decision"]["applyNetworkPolicyAmendment"]["network_policy_amendment"]["host"],
        "a"
    );
}
#[test]
fn t17_generic_fallback_has_no_invented_session() {
    let mut p = params("root");
    p["proposedExecpolicyAmendment"] = json!(["echo", "a"]);
    let m = approval::menu(COMMAND, &p).unwrap();
    assert_eq!(m.choices.len(), 3);
    assert!(!m.choices.iter().any(|c| c.response["decision"] == "acceptForSession"));
}
#[test]
fn t17_crlf_prefix_not_offered() {
    for a in ["bad\ncommand", "bad\rcommand"] {
        let mut p = params("root");
        p["proposedExecpolicyAmendment"] = json!([a]);
        let m = approval::menu(COMMAND, &p).unwrap();
        assert_eq!(m.choices.len(), 2);
    }
}
#[test]
fn t17_human_once_only_rejects_session_and_rules() {
    for d in [
        json!("acceptForSession"),
        json!({"acceptWithExecpolicyAmendment":{"execpolicy_amendment":["git"]}}),
        json!({"applyNetworkPolicyAmendment":{"network_policy_amendment":{"host":"a","action":"allow"}}}),
    ] {
        let mut p = params("root");
        p["kind"] = json!("humanCommand");
        p["availableDecisions"] = json!(["accept", d, "cancel"]);
        assert!(matches!(approval::menu(COMMAND, &p), Err(Error::Protocol)));
    }
}
#[test]
fn t17_human_and_stdin_are_not_blanket_denied() {
    for kind in ["humanCommand", "writeStdin"] {
        let mut p = params("root");
        p["kind"] = json!(kind);
        p["availableDecisions"] = json!(["accept", "decline", "cancel"]);
        assert_eq!(approval::menu(COMMAND, &p).unwrap().choices.len(), 3);
    }
}
#[test]
fn t17_explicit_click_only_no_accept_before_click() {
    let mut e = ready();
    send(&mut e, req(json!(1), COMMAND, params("root")), 0);
    assert!(wires(&drain(&mut e)).is_empty());
    e.answer(&key(json!(1)), 0, None, 1).unwrap();
    assert_eq!(wires(&drain(&mut e))[0], json!({"id":1,"result":{"decision":"accept"}}));
    assert_eq!(e.answer(&key(json!(1)), 0, None, 2), Err(Error::Stale));
}
#[test]
fn t17_cannot_transplant_other_question_amendment() {
    let mut e = ready();
    let mut p = params("root");
    p["proposedExecpolicyAmendment"] = json!(["git", "status"]);
    send(&mut e, req(json!(1), COMMAND, p), 0);
    drain(&mut e);
    assert_eq!(e.answer(&key(json!(1)), 1, Some(json!({"execpolicy_amendment":["rm"]})), 1), Err(Error::InvalidChoice));
    e.answer(&key(json!(1)), 1, None, 1).unwrap();
    assert_eq!(
        wires(&drain(&mut e))[0]["result"]["decision"]["acceptWithExecpolicyAmendment"]["execpolicy_amendment"],
        json!(["git", "status"])
    );
}
#[test]
fn t18_file_menu_allows_session_and_cancel() {
    let m = approval::menu(FILE, &json!({"grantRoot":"/outside/.ssh"})).unwrap();
    assert_eq!(m.choices.len(), 3);
    assert_eq!(m.choices[1].response, json!({"decision":"acceptForSession"}));
    assert_eq!(m.choices[2].response, json!({"decision":"cancel"}));
}
#[test]
fn t18_permissions_projection_and_scopes() {
    let p = json!({"permissions":{"network":{"enabled":true},"fileSystem":{"read":["/outside/read"],"write":["/outside/write"]}}});
    let m = approval::menu(PERMISSIONS, &p).unwrap();
    assert_eq!(m.choices.len(), 4);
    let g = &m.choices[0].response["permissions"];
    assert_eq!(
        g["fileSystem"]["entries"],
        json!([{"path":{"type":"path","path":"/outside/read"},"access":"read"},{"path":{"type":"path","path":"/outside/write"},"access":"write"}])
    );
    assert_eq!(m.choices[1].response["strictAutoReview"], true);
    assert_eq!(m.choices[2].response["scope"], "session");
    assert_eq!(m.choices[3].response["permissions"], json!({}));
}
#[test]
fn t18_entries_precede_legacy_permission_roots() {
    let p = json!({"permissions":{"fileSystem":{"read":["/not-granted"],"entries":[{"path":{"type":"special","value":{"kind":"root"}},"access":"write"}]}}});
    let m = approval::menu(PERMISSIONS, &p).unwrap();
    assert!(m.choices[0].response["permissions"]["fileSystem"]["read"].is_null());
    assert_eq!(
        m.choices[0].response["permissions"]["fileSystem"]["entries"],
        p["permissions"]["fileSystem"]["entries"]
    );
}
fn mcp_params(thread: &str) -> Value {
    json!({"threadId":thread,"turnId":null,"serverName":"synthetic","environmentId":null,"mode":"form","message":"Run?","requestedSchema":{"type":"object","properties":{}},"_meta":{"codex_approval_kind":"mcp_tool_call","persist":["session","always"]}})
}
#[test]
fn t18_mcp_persist_wire_action_is_accept() {
    let p = mcp_params("root");
    let m = approval::menu(MCP, &p).unwrap();
    assert_eq!(m.choices.len(), 4);
    assert_eq!(m.choices[1].response, json!({"action":"accept","content":null,"_meta":{"persist":"session"}}));
    assert_eq!(m.choices[2].response["_meta"]["persist"], "always");
    assert_eq!(m.choices[3].response["action"], "cancel");
}
#[test]
fn t18_mcp_no_invented_persist() {
    let mut p = mcp_params("root");
    p["_meta"] = Value::Null;
    let m = approval::menu(MCP, &p).unwrap();
    assert_eq!(m.choices.len(), 3);
    assert!(m.choices.iter().all(|c| c.response["_meta"].is_null()));
}
#[test]
fn t18_mcp_form_validates_required_types_and_no_extra() {
    let mut p = mcp_params("root");
    p["requestedSchema"] = json!({"type":"object","properties":{"count":{"type":"integer","minimum":1}},"required":["count"],"additionalProperties":false});
    let m = approval::menu(MCP, &p).unwrap();
    assert!(m.form);
    for v in [json!({}), json!({"count":"1"}), json!({"count":0}), json!({"count":1,"extra":true})] {
        assert_eq!(approval::input(MCP, &p, &m, 0, Some(v)), Err(Error::InvalidChoice));
    }
    let r = approval::input(MCP, &p, &m, 0, Some(json!({"count":1}))).unwrap();
    assert_eq!(r["content"], json!({"count":1}));
}
#[test]
fn t18_verification_unsupported_not_fake_success() {
    let mut e = ready();
    let p = json!({"threadId":"root","turnId":null,"serverName":"s","environmentId":null,"mode":"openai/userVerification","title":"verify","description":"synthetic","challenge":"not-a-secret","_meta":null});
    send(&mut e, req(json!(9), MCP, p), 0);
    let w = wires(&drain(&mut e));
    assert_eq!(w[0]["error"]["code"], -32601);
    assert_eq!(e.pending_count(), 0);
}
#[test]
fn t18_url_and_user_input_pass_through_inert() {
    let mut e = ready();
    let p = json!({"threadId":"root","turnId":null,"serverName":"s","environmentId":null,"mode":"url","message":"example.com","url":"https://fake-user@example.test/a","elicitationId":"e","_meta":null});
    send(&mut e, req(json!(1), MCP, p.clone()), 0);
    let a = drain(&mut e);
    assert!(wires(&a).is_empty());
    assert!(a.iter().any(|a| matches!(a,Action::Ui{event:UiEvent::Request{params,..}} if params==&p)));
}
#[test]
fn t18_user_input_secret_not_cached_after_response() {
    let mut e = ready();
    let p = json!({"threadId":"root","turnId":"turn-root","itemId":"q","questions":[{"id":"q1","header":"h","question":"q","isSecret":true,"options":null}],"isBlocking":true});
    send(&mut e, req(json!(10), INPUT, p), 0);
    drain(&mut e);
    e.answer(&key(json!(10)), 0, Some(json!({"q1":{"answers":["synthetic-secret-canary"]}})), 1).unwrap();
    let _ = drain(&mut e);
    let pending = e.ledger.get(&RpcId::Number(10)).unwrap();
    assert_eq!(pending.params, Value::Null);
    assert!(pending.menu.choices.is_empty());
}
#[test]
fn t18_user_input_only_index_zero_submits_and_invalid_index_keeps_pending() {
    let mut e = ready();
    let p = json!({"threadId":"root","turnId":"turn-root","itemId":"q","questions":[{"id":"q1","header":"h","question":"q","isSecret":false,"options":null}],"isBlocking":true});
    send(&mut e, req(json!(10), INPUT, p), 0);
    drain(&mut e);
    let fields = json!({"q1":{"answers":["synthetic answer"]}});
    for index in [1, usize::MAX] {
        assert_eq!(e.answer(&key(json!(10)), index, Some(fields.clone()), 1), Err(Error::InvalidChoice));
        assert!(wires(&drain(&mut e)).is_empty());
        assert_eq!(e.pending_count(), 1);
    }
    e.answer(&key(json!(10)), 0, Some(fields.clone()), 2).unwrap();
    assert_eq!(wires(&drain(&mut e)), vec![json!({"id":10,"result":{"answers":fields}})]);
    assert_eq!(e.pending_count(), 0);
}
#[test]
fn t19_number_and_string_ids_are_distinct() {
    let mut e = ready();
    for id in [json!(7), json!("7")] {
        send(&mut e, req(id, COMMAND, params("root")), 0);
    }
    drain(&mut e);
    assert_eq!(e.pending_count(), 2);
    e.dismiss(&key(json!(7)), 1).unwrap();
    e.answer(&key(json!("7")), 0, None, 1).unwrap();
    let w = wires(&drain(&mut e));
    assert_eq!(w[0]["id"], 7);
    assert_eq!(w[1]["id"], "7");
}
#[test]
fn t19_same_item_multiple_rpc_ids_independent() {
    let mut e = ready();
    for n in 1..=2 {
        let mut p = params("root");
        p["approvalId"] = json!(format!("a{n}"));
        send(&mut e, req(json!(n), COMMAND, p), 0);
    }
    assert_eq!(e.pending_count(), 2);
}
#[test]
fn t19_duplicate_replay_never_extends_receipt_deadline() {
    let mut e = ready();
    let r = req(json!(1), COMMAND, params("root"));
    send(&mut e, r.clone(), 0);
    drain(&mut e);
    send(&mut e, r.clone(), 59_999);
    assert!(drain(&mut e).is_empty());
    e.tick(60_000).unwrap();
    assert_eq!(wires(&drain(&mut e))[0]["result"]["decision"], "decline");
    send(&mut e, r, 60_001);
    assert!(drain(&mut e).is_empty());
}
#[test]
fn t19_same_id_different_payload_is_protocol_error() {
    let mut e = ready();
    send(&mut e, req(json!(1), COMMAND, params("root")), 0);
    let mut p = params("root");
    p["command"] = json!("different");
    assert_eq!(e.receive(41, &serde_json::to_vec(&req(json!(1), COMMAND, p)).unwrap(), 1), Err(Error::Protocol));
    assert_eq!(e.phase(), Phase::Interrupting);
}
#[test]
fn t19_unknown_thread_shown_declined_never_parent_bound() {
    let mut e = new();
    drain(&mut e);
    let p = params("not-yet-known");
    send(&mut e, req(json!(1), COMMAND, p.clone()), 0);
    let a = drain(&mut e);
    assert!(a
        .iter()
        .any(|a| matches!(a,Action::Ui{event:UiEvent::Request{known_thread:false,params,..}} if params==&p)));
    assert_eq!(wires(&a)[0], json!({"id":1,"result":{"decision":"decline"}}));
    assert_eq!(e.answer(&key(json!(1)), 0, None, 1), Err(Error::Stale));
}
#[test]
fn t19_known_child_mcp_nullable_turn_and_no_item() {
    let mut e = ready();
    e.know("child").unwrap();
    let p = mcp_params("child");
    send(&mut e, req(json!(4), MCP, p.clone()), 0);
    let a = drain(&mut e);
    assert!(a
        .iter()
        .any(|a| matches!(a,Action::Ui{event:UiEvent::Request{known_thread:true,params,..}} if params==&p)));
    e.answer(&key(json!(4)), 1, None, 1).unwrap();
    assert_eq!(wires(&drain(&mut e))[0]["id"], 4);
}
#[test]
fn t19_pending_32_limit_33_declines_without_eviction() {
    let mut e = ready();
    for n in 0..33 {
        send(&mut e, req(json!(n), COMMAND, params("root")), 0);
        drain(&mut e);
    }
    assert_eq!(e.pending_count(), 32);
    assert_eq!(e.ledger.get(&RpcId::Number(32)).unwrap().delivery, Delivery::Queued);
}
#[test]
fn t19_resolved_and_terminal_close_without_second_response() {
    let mut e = active();
    send(&mut e, req(json!(1), COMMAND, params("root")), 0);
    drain(&mut e);
    send(&mut e, json!({"method":"serverRequest/resolved","params":{"threadId":"root","requestId":1}}), 1);
    assert_eq!(e.answer(&key(json!(1)), 0, None, 2), Err(Error::Stale));
    assert!(wires(&drain(&mut e)).is_empty());
}
#[test]
fn t19_parent_terminal_does_not_close_active_child() {
    let mut e = active();
    e.know("child").unwrap();
    send(&mut e, turn("child", "ct", "inProgress"), 0);
    let mut p = params("child");
    p["turnId"] = json!("ct");
    send(&mut e, req(json!(1), COMMAND, p), 0);
    send(&mut e, turn("root", "turn-root", "completed"), 1);
    assert_eq!(e.pending_count(), 1);
    assert!(e.active());
}
#[test]
fn t19_stall_boundary_fake_clock_300_1200_not_1500() {
    let mut e = active();
    e.tick(299_999).unwrap();
    assert!(drain(&mut e).is_empty());
    e.tick(300_000).unwrap();
    assert!(drain(&mut e).iter().any(|a| matches!(a,Action::Ui{event:UiEvent::Notice{message,..}} if message==NOTICE)));
    assert_eq!(e.phase(), Phase::Ready);
    e.tick(1_199_999).unwrap();
    assert_eq!(e.phase(), Phase::Ready);
    e.tick(1_200_000).unwrap();
    let a = drain(&mut e);
    assert_eq!(e.phase(), Phase::Interrupting);
    assert_eq!(wires(&a)[0]["params"], json!({"threadId":"root","turnId":"turn-root"}));
    assert!(!wires(&a).iter().any(|v| v.get("result").is_some()));
}
#[test]
fn t19_long_active_work_over_20_minutes_not_aborted() {
    let mut e = active();
    for i in 1..20 {
        send(&mut e, delta("root"), i * 299_000);
        drain(&mut e);
        assert_eq!(e.phase(), Phase::Ready);
    }
}
#[test]
fn t19_known_child_event_resets_silence_unknown_does_not() {
    let mut e = active();
    e.know("child").unwrap();
    send(&mut e, delta("child"), 299_999);
    drain(&mut e);
    e.tick(300_000).unwrap();
    assert!(drain(&mut e).is_empty());
    send(&mut e, delta("stranger"), 1_499_998);
    drain(&mut e);
    e.tick(1_499_999).unwrap();
    assert_eq!(e.phase(), Phase::Interrupting);
}
#[test]
fn t19_pending_timeout_prioritizes_then_restarts_silence() {
    let mut e = active();
    send(&mut e, req(json!(1), COMMAND, params("root")), 299_999);
    drain(&mut e);
    e.tick(359_998).unwrap();
    assert_eq!(e.pending_count(), 1);
    e.tick(359_999).unwrap();
    assert_eq!(e.pending_count(), 0);
    drain(&mut e);
    e.tick(659_998).unwrap();
    assert!(drain(&mut e).is_empty());
    e.tick(659_999).unwrap();
    assert!(drain(&mut e).iter().any(|a| matches!(a, Action::Ui { event: UiEvent::Notice { .. } })));
}
#[test]
fn t19_cleanup_interrupts_exact_ids_global_10s_then_term_kill_join() {
    let mut e = active();
    for i in 0..3 {
        let t = format!("child{i}");
        e.know(&t).unwrap();
        send(&mut e, turn(&t, &format!("turn{i}"), "inProgress"), 0);
    }
    drain(&mut e);
    e.stop(0).unwrap();
    let a = drain(&mut e);
    let w = wires(&a);
    assert_eq!(w.len(), 4);
    assert!(w.iter().all(|v| v["method"] == "turn/interrupt"));
    e.tick(9_999).unwrap();
    assert!(drain(&mut e).is_empty());
    e.tick(10_000).unwrap();
    assert!(matches!(drain(&mut e)[0], Action::Terminate));
    e.tick(12_000).unwrap();
    assert!(matches!(drain(&mut e)[0], Action::Kill));
    e.tick(14_000).unwrap();
    assert!(matches!(drain(&mut e)[0], Action::Join));
    assert_eq!(e.cleaned(false, true, 14_000), Err(Error::Cleanup));
    e.cleaned(true, true, 14_000).unwrap();
    assert_eq!(e.phase(), Phase::Discarded);
}
#[test]
fn t19_stop_during_stall_is_immediate_and_new_event_cannot_cancel() {
    let mut e = active();
    e.tick(300_000).unwrap();
    drain(&mut e);
    e.stop(300_001).unwrap();
    send(&mut e, delta("root"), 300_002);
    assert_eq!(e.phase(), Phase::Interrupting);
    e.tick(310_001).unwrap();
    assert_eq!(e.phase(), Phase::Terminating);
}
#[test]
fn t19_no_fake_decline_for_unreceived_request() {
    let mut e = active();
    e.tick(1_200_000).unwrap();
    let a = drain(&mut e);
    assert!(a.iter().all(|a| !matches!(a, Action::Ui { event: UiEvent::Closed { .. } })));
    assert!(e.ledger.is_empty());
}
#[test]
fn t20_closed_card_decline_differs_from_explicit_cancel() {
    let mut e = ready();
    send(&mut e, req(json!(1), COMMAND, params("root")), 0);
    send(&mut e, req(json!(2), COMMAND, params("root")), 0);
    drain(&mut e);
    e.dismiss(&key(json!(1)), 1).unwrap();
    e.answer(&key(json!(2)), 1, None, 1).unwrap();
    let w = wires(&drain(&mut e));
    assert_eq!(w[0]["result"]["decision"], "decline");
    assert_eq!(w[1]["result"]["decision"], "cancel");
}
#[test]
fn t20_timeout_race_late_accept_and_wrong_generation_discarded() {
    let mut e = ready();
    send(&mut e, req(json!(1), COMMAND, params("root")), 0);
    drain(&mut e);
    // A stale click must be rejected while the same id is still genuinely answerable.
    // Testing only after timeout would let a missing generation check hide behind closure.
    let mut stale = key(json!(1));
    stale.generation = 40;
    assert_eq!(e.answer(&stale, 0, None, 1), Err(Error::Stale));
    assert!(wires(&drain(&mut e)).is_empty());
    assert_eq!(e.pending_count(), 1);
    assert_eq!(e.answer(&key(json!(1)), 0, None, 60_000), Err(Error::Stale));
    let a = wires(&drain(&mut e));
    assert_eq!(a.len(), 1);
    assert_eq!(a[0]["result"]["decision"], "decline");
    let mut k = key(json!(1));
    k.generation = 40;
    assert_eq!(e.answer(&k, 0, None, 60_001), Err(Error::Stale));
    e.receive(40, b"bad", 0).unwrap();
}
#[test]
fn t20_pipe_failure_is_undelivered_and_stops() {
    let mut e = ready();
    send(&mut e, req(json!(1), COMMAND, params("root")), 0);
    drain(&mut e);
    e.dismiss(&key(json!(1)), 1).unwrap();
    drain(&mut e);
    e.written(&key(json!(1)), false, 1).unwrap();
    assert_eq!(e.ledger.get(&RpcId::Number(1)).unwrap().delivery, Delivery::Undelivered);
    assert_eq!(e.phase(), Phase::Interrupting);
}
#[test]
fn t22_unknown_method_enum_shape_and_duplicate_keys_fail_closed() {
    for bytes in [
        br#"{"method":"unknown","params":{}}"#.as_slice(),
        br#"{"method":"item/commandExecution/requestApproval","id":1,"params":{}}"#,
        br#"{"method":"x","method":"y"}"#,
        br#"{"id":1,"result":{},"error":{}}"#,
        br#"{"id":1.0,"method":"unknown","params":{}}"#,
    ] {
        let mut e = ready();
        assert_eq!(e.receive(41, bytes, 0), Err(Error::Protocol));
        assert_eq!(e.phase(), Phase::Interrupting);
    }
}
#[test]
fn t22_line_cap_and_clock_regression() {
    let mut e = ready();
    assert_eq!(e.receive(41, &vec![b'x'; LINE_MAX + 1], 0), Err(Error::Limit));
    let mut e = ready();
    e.tick(2).unwrap();
    assert_eq!(e.tick(1), Err(Error::Clock));
}
#[test]
fn t22_aggregate_queue_byte_cap_is_not_line_count() {
    let mut e = active();
    let mut v = delta("root");
    v["params"]["delta"] = json!("x".repeat(900_000));
    send(&mut e, v.clone(), 0);
    send(&mut e, v.clone(), 1);
    assert_eq!(e.receive(41, &serde_json::to_vec(&v).unwrap(), 2), Err(Error::Limit));
    assert_eq!(e.phase(), Phase::Killing); // hard overflow advances bounded cleanup
    assert!(e.buffered_bytes() <= QUEUE_SHARE_MAX);
}
#[test]
fn t22_cleanup_failure_never_ready_or_discarded() {
    let mut e = active();
    e.stop(0).unwrap();
    for now in [10_000, 12_000, 14_000, 16_000] {
        e.tick(now).unwrap();
        drain(&mut e);
    }
    assert_eq!(e.phase(), Phase::Failed);
    assert_eq!(e.cleaned(true, false, 16_000), Err(Error::Cleanup));
}
#[test]
fn t22_no_resume_subscribe_config_write_or_fork() {
    let mut e = active();
    e.know("child").unwrap();
    send(&mut e, delta("child"), 1);
    e.stop(2).unwrap();
    for v in wires(&drain(&mut e)) {
        assert!(!["thread/subscribe", "thread/read", "thread/resume", "thread/fork", "config/write"]
            .contains(&v["method"].as_str().unwrap_or("")));
    }
}

#[derive(Default)]
struct Fake {
    incoming: VecDeque<process::Frame>,
    writes: Vec<Value>,
    steps: Vec<&'static str>,
    join_ok: bool,
    kill_count: Option<std::rc::Rc<std::cell::Cell<usize>>>,
    join_unverified: bool,
    receive_error: Option<Error>,
    fail_send: bool,
    clock: Option<std::rc::Rc<std::cell::Cell<u64>>>,
    receive_at: u64,
}
impl driver::Transport for Fake {
    fn send(&mut self, ticket: u64, bytes: Vec<u8>) -> Result<(), Error> {
        if self.fail_send {
            return Err(Error::Transport);
        }
        self.writes.push(serde_json::from_slice(&bytes).unwrap());
        self.incoming.push_back(process::Frame::Written(ticket, true));
        Ok(())
    }
    fn receive(&mut self, _: Duration) -> Result<Option<process::Frame>, Error> {
        if let Some(clock) = &self.clock {
            clock.set(self.receive_at);
        }
        if let Some(error) = self.receive_error.take() {
            return Err(error);
        }
        Ok(self.incoming.pop_front())
    }
    fn terminate(&mut self) -> Result<(), Error> {
        self.steps.push("TERM");
        Ok(())
    }
    fn kill(&mut self) -> Result<(), Error> {
        self.steps.push("KILL");
        if let Some(count) = &self.kill_count {
            count.set(count.get() + 1);
        }
        Ok(())
    }
    fn join(&mut self, _: Duration) -> Result<(), Error> {
        self.steps.push("JOIN");
        if self.join_unverified {
            return Err(Error::CleanupUnverified);
        }
        if self.join_ok {
            Ok(())
        } else {
            Err(Error::Cleanup)
        }
    }
}
#[test]
fn t19_fake_app_server_driver_runs_cleanup_and_generation_disposal() {
    let e = active();
    let fake = Fake { join_ok: true, ..Fake::default() };
    let mut d = driver::Driver::new(e, fake);
    d.engine.stop(0).unwrap();
    for now in [0, 10_000, 12_000, 14_000] {
        d.step(now, Duration::ZERO).unwrap();
    }
    assert_eq!(d.engine.phase(), Phase::Discarded);
}
#[test]
fn t20_fake_transport_broken_pipe_never_claims_delivered() {
    let e = ready();
    let fake = Fake { fail_send: true, ..Fake::default() };
    let mut d = driver::Driver::new(e, fake);
    send(&mut d.engine, req(json!(1), COMMAND, params("root")), 0);
    d.engine.dismiss(&key(json!(1)), 0).unwrap();
    let ui = d.step(0, Duration::ZERO).unwrap();
    assert!(ui.iter().any(|u| matches!(u, UiEvent::Closed { delivery: Delivery::Undelivered, .. })));
    assert_eq!(d.engine.phase(), Phase::Interrupting);
}
#[test]
fn t22_owned_fake_stdio_and_process_group_cleanup() {
    let mut c = std::process::Command::new("/bin/sh");
    c.args(["-c", "printf '%s\\n' '{\"method\":\"synthetic\"}'; cat >/dev/null"]).env_clear();
    let mut p = process::OwnedProcess::fake(c).unwrap();
    let frame = p.receive(Duration::from_secs(2)).unwrap().unwrap();
    assert!(matches!(frame, process::Frame::Line(_)));
    let _ = p.terminate();
    std::thread::sleep(Duration::from_millis(20));
    let _ = p.kill();
    assert_eq!(p.join(Duration::from_secs(2)), Err(Error::CleanupUnverified));
    assert!(p.known_resources_reaped());
}

#[test]
fn t16_same_launcher_auth_forwarding_exact_bytes_and_no_other_vars() {
    let values = vec![
        ("HOME".into(), "".into()),
        (
            "CODEX_HOME".into(),
            serde_json::from_str::<Value>(include_str!("fixtures/synthetic-environment.json")).unwrap()
                ["opaqueCodexHome"]
                .as_str()
                .unwrap()
                .into(),
        ),
        ("SECRET_CANARY".into(), "not-forwarded-to-c1".into()),
    ];
    let env = LauncherEnvironment::synthetic(41, values);
    let mut command = std::process::Command::new("/fake/not-executed");
    command.env_clear();
    env.forward_auth_to(&mut command);
    let vars: Vec<_> = command.get_envs().map(|(k, v)| (k.to_os_string(), v.unwrap().to_os_string())).collect();
    assert_eq!(
        vars,
        vec![
            (
                "CODEX_HOME".into(),
                serde_json::from_str::<Value>(include_str!("fixtures/synthetic-environment.json")).unwrap()
                    ["opaqueCodexHome"]
                    .as_str()
                    .unwrap()
                    .into()
            ),
            ("HOME".into(), "".into())
        ]
    );
    let empty = LauncherEnvironment::synthetic(41, vec![]);
    let mut c = std::process::Command::new("/fake/not-executed");
    c.env_clear();
    empty.forward_auth_to(&mut c);
    assert_eq!(c.get_envs().count(), 0);
}
#[test]
fn t22_all_ten_pin_server_requests_supported_or_explicit_error() {
    let samples: Vec<Value> = serde_json::from_str(include_str!("fixtures/synthetic-server-requests.json")).unwrap();
    assert_eq!(samples.len(), 10);
    for v in samples {
        let mut e = ready();
        assert!(Document::Requests.validate(&v), "{}", v["method"]);
        send(&mut e, v.clone(), 0);
        let a = drain(&mut e);
        assert!(a.iter().any(|a| matches!(a, Action::Ui { event: UiEvent::Request { .. } })));
        if ![COMMAND, FILE, INPUT, PERMISSIONS].contains(&v["method"].as_str().unwrap()) {
            assert_eq!(wires(&a)[0]["error"]["code"], -32601);
        }
    }
}
#[test]
fn t18_file_diff_binding_requires_same_thread_turn_item() {
    let mut e = active();
    let item = json!({"type":"fileChange","id":"item","changes":[{"path":"/outside/.ssh/x","kind":{"type":"update","move_path":"/outside/new"},"diff":"diff-canary"}],"status":"inProgress"});
    let v =
        json!({"method":"item/started","params":{"threadId":"root","turnId":"turn-root","item":item,"startedAtMs":0}});
    send(&mut e, v, 0);
    drain(&mut e);
    let p = json!({"threadId":"root","turnId":"turn-root","itemId":"item","startedAtMs":0,"grantRoot":"/outside"});
    send(&mut e, req(json!(1), FILE, p), 0);
    let a = drain(&mut e);
    assert!(a.iter().any(|a| matches!(a,Action::Ui{event:UiEvent::Request{bound_item:Some(i),..}} if i==&item)));
}
#[test]
fn t19_auto_child_discovery_from_collab_not_root_filter() {
    let mut e = active();
    let item = json!({"type":"subAgentActivity","id":"agent-item","kind":"spawn","agentThreadId":"child-new","agentPath":"/root/a","model":null,"reasoningEffort":null});
    let mut v =
        json!({"method":"item/started","params":{"threadId":"root","turnId":"turn-root","item":item,"startedAtMs":0}});
    // The actual pin activity enum is checked, rather than accepting invented names.
    let doc: Value = serde_json::from_str(include_str!("fixtures/ServerNotification.json")).unwrap();
    v["params"]["item"]["kind"] = doc["definitions"]["SubAgentActivityKind"]["enum"][0].clone();
    send(&mut e, v, 0);
    send(&mut e, req(json!(1), COMMAND, params("child-new")), 0);
    assert_eq!(e.pending_count(), 1);
}
#[test]
fn t19_unknown_then_metadata_only_next_independent_request_is_answerable() {
    let mut e = ready();
    send(&mut e, req(json!(1), COMMAND, params("new")), 0);
    e.know("new").unwrap();
    assert_eq!(e.answer(&key(json!(1)), 0, None, 1), Err(Error::Stale));
    send(&mut e, req(json!(2), COMMAND, params("new")), 1);
    e.answer(&key(json!(2)), 0, None, 2).unwrap();
}
#[test]
fn t19_conflicting_resolved_context_is_not_cross_bound() {
    let mut e = ready();
    send(&mut e, req(json!(1), COMMAND, params("root")), 0);
    let v = json!({"method":"serverRequest/resolved","params":{"threadId":"wrong-child","requestId":1}});
    assert_eq!(e.receive(41, &serde_json::to_vec(&v).unwrap(), 1), Err(Error::Protocol));
}
#[test]
fn t19_outgoing_and_local_ticks_never_reset_silence() {
    let mut e = active();
    for t in [1, 10_000, 200_000, 299_999] {
        e.tick(t).unwrap();
        drain(&mut e);
    }
    e.tick(300_000).unwrap();
    assert!(drain(&mut e).iter().any(|a| matches!(a, Action::Ui { event: UiEvent::Notice { .. } })));
}
#[test]
fn t20_stop_closes_received_before_interrupt_and_discards_late() {
    let mut e = active();
    send(&mut e, req(json!(1), COMMAND, params("root")), 0);
    drain(&mut e);
    e.stop(1).unwrap();
    let w = wires(&drain(&mut e));
    assert_eq!(w[0]["result"]["decision"], "decline");
    assert_eq!(w[1]["method"], "turn/interrupt");
    e.cleaned(true, true, 2).unwrap();
    e.receive(41, b"late invalid bytes", 3).unwrap();
    assert_eq!(e.phase(), Phase::Discarded);
}
#[test]
fn t22_invalid_start_response_fails_and_does_not_become_ready() {
    let mut e = new();
    let init = wires(&drain(&mut e)).remove(0);
    send(&mut e, json!({"id":init["id"],"result":sample("InitializeResponse")}), 0);
    let w = wires(&drain(&mut e));
    let id = w.iter().find(|v| v["method"] == "thread/start").unwrap()["id"].clone();
    assert_eq!(
        e.receive(41, &serde_json::to_vec(&json!({"id":id,"result":{"thread":{"id":"root"}}})).unwrap(), 0),
        Err(Error::Protocol)
    );
    assert_ne!(e.phase(), Phase::Ready);
}
#[test]
fn t21_atomic_consent_exact_tuple_revoke_partial_and_old_rejected() {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::temp_dir().join(format!("forge-c2-consent-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = consent::ConsentStore::new(&path).unwrap();
    let tuple = ConsentTuple::expected("synthetic-digest");
    assert!(!store.accepted(&tuple));
    store.set(&tuple, true).unwrap();
    assert!(store.accepted(&tuple));
    assert!(!store.accepted(&ConsentTuple::expected("changed")));
    store.set(&tuple, false).unwrap();
    assert!(!store.accepted(&tuple));
    std::fs::write(path.join("codex-c2-consent.json"), b"{\"accepted\":true,").unwrap();
    assert!(!store.accepted(&tuple));
    let mut old = serde_json::to_value(&tuple).unwrap();
    old["connectionContractSha256"] = json!("1209633e227bd1c273515fd2aff93d60b76968d33bc460656cd444aa0804de39");
    std::fs::write(
        path.join("codex-c2-consent.json"),
        serde_json::to_vec(&json!({"tuple":old,"accepted":true})).unwrap(),
    )
    .unwrap();
    assert!(!store.accepted(&tuple));
    std::fs::remove_dir_all(path).unwrap();
}
#[test]
fn t22_twenty_owned_fake_connect_disconnect_cycles() {
    for _ in 0..20 {
        let mut c = std::process::Command::new("/bin/sh");
        c.args(["-c", "cat >/dev/null"]).env_clear();
        let mut p = process::OwnedProcess::fake(c).unwrap();
        let _ = p.terminate();
        let _ = p.kill();
        assert_eq!(p.join(Duration::from_secs(2)), Err(Error::CleanupUnverified));
        assert!(p.known_resources_reaped());
    }
}

#[test]
fn t22_separate_process_group_descendant_collected_unowned_sibling_survives() {
    use std::os::unix::process::CommandExt;
    struct Guard(std::process::Child);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut sibling = Guard(std::process::Command::new("/bin/sleep").arg("10").process_group(0).spawn().unwrap());
    let mut c = std::process::Command::new("/usr/bin/python3");
    c.args(["-u","-c","import subprocess,time; p=subprocess.Popen(['/bin/sleep','10'], start_new_session=True); print(p.pid,flush=True); time.sleep(10)"]).env_clear();
    let mut p = process::OwnedProcess::fake(c).unwrap();
    let frame = p.receive(Duration::from_secs(2)).unwrap().unwrap();
    assert!(matches!(frame, process::Frame::Line(_)));
    p.observe_descendants().unwrap();
    let _ = p.terminate();
    let _ = p.kill();
    assert_eq!(p.join(Duration::from_secs(2)), Err(Error::CleanupUnverified));
    assert!(p.known_resources_reaped());
    assert!(sibling.0.try_wait().unwrap().is_none());
}
#[test]
fn t22_fake_server_oversized_line_reports_limit_bounded() {
    let mut c = std::process::Command::new("/usr/bin/python3");
    c.args(["-u", "-c", "import sys,time; sys.stdout.write('x'*1048578+'\\n'); sys.stdout.flush(); time.sleep(10)"])
        .env_clear();
    let mut p = process::OwnedProcess::fake(c).unwrap();
    assert!(matches!(p.receive(Duration::from_secs(2)).unwrap().unwrap(), process::Frame::Fault(Error::Limit)));
    let _ = p.kill();
    assert_eq!(p.join(Duration::from_secs(2)), Err(Error::CleanupUnverified));
    assert!(p.known_resources_reaped());
}
#[test]
fn t22_fake_stderr_flood_drains_without_log_or_deadlock() {
    let mut c = std::process::Command::new("/usr/bin/python3");
    c.args(["-u","-c","import sys,time; sys.stderr.write('synthetic-secret-canary'*100000); sys.stderr.flush(); print('{}',flush=True); time.sleep(10)"]).env_clear();
    let mut p = process::OwnedProcess::fake(c).unwrap();
    let frame = p.receive(Duration::from_secs(2)).unwrap().unwrap();
    assert!(matches!(frame, process::Frame::Fault(Error::Limit)));
    let _ = p.kill();
    assert_eq!(p.join(Duration::from_secs(2)), Err(Error::CleanupUnverified));
    assert!(p.known_resources_reaped());
}
#[test]
fn t17_shell_wrapper_prefix_label_matches_pin_presentation() {
    for args in [json!(["bash", "-lc", "echo synthetic"]), json!(["/bin/zsh", "-c", "echo synthetic"])] {
        let mut p = params("root");
        p["proposedExecpolicyAmendment"] = args;
        let m = approval::menu(COMMAND, &p).unwrap();
        assert_eq!(m.choices[1].label, "Yes, and don't ask again for commands that start with `echo synthetic`");
    }
}
#[test]
fn t19_turn_terminal_invalidates_only_its_pending_and_late_click() {
    let mut e = active();
    send(&mut e, req(json!(1), COMMAND, params("root")), 0);
    drain(&mut e);
    send(&mut e, turn("root", "turn-root", "completed"), 1);
    assert_eq!(e.pending_count(), 0);
    assert_eq!(e.answer(&key(json!(1)), 0, None, 2), Err(Error::Stale));
    assert!(wires(&drain(&mut e)).is_empty());
}
#[test]
fn t22_experimental_fields_preserved_and_unknown_enum_is_error() {
    let mut e = ready();
    let mut p = params("root");
    p["additionalPermissions"] = json!({"network":{"enabled":true}});
    p["availableDecisions"] = json!(["accept", "cancel"]);
    send(&mut e, req(json!(1), COMMAND, p.clone()), 0);
    let a = drain(&mut e);
    assert!(a.iter().any(|a| matches!(a,Action::Ui{event:UiEvent::Request{params,..}} if params==&p)));
    p["kind"] = json!("inventedKind");
    assert_eq!(e.receive(41, &serde_json::to_vec(&req(json!(2), COMMAND, p)).unwrap(), 1), Err(Error::Protocol));
}

#[test]
fn t16_typed_auth_expiry_invalidates_current_generation_not_stale() {
    let mut e = active();
    let error = json!({"method":"error","params":{"threadId":"root","turnId":"turn-root","willRetry":false,"error":{"message":"synthetic upstream message","codexErrorInfo":"unauthorized"}}});
    e.receive(40, &serde_json::to_vec(&error).unwrap(), 1).unwrap();
    assert!(e.auth_valid);
    send(&mut e, error, 1);
    assert!(!e.auth_valid);
    assert!(!e.can_send());
    let a = drain(&mut e);
    assert!(a.iter().any(
        |a| matches!(a,Action::Ui{event:UiEvent::AuthExpired{generation:41,message,..}} if message==AUTH_EXPIRED)
    ));
    assert_eq!(e.phase(), Phase::Interrupting);
}

#[test]
fn t19_turn_start_response_missing_is_watched_and_duplicate_start_busy() {
    let mut e = ready();
    let input = json!([{"type":"text","text":"x","text_elements":[]}]);
    e.start_turn("root", input.clone(), 0).unwrap();
    assert_eq!(e.start_turn("root", input, 1), Err(Error::Busy));
    drain(&mut e);
    e.tick(1_200_000).unwrap();
    assert_eq!(e.phase(), Phase::Interrupting);
    assert!(wires(&drain(&mut e)).is_empty());
}
#[test]
fn t19_terminal_before_start_response_never_reactivates_turn() {
    let mut e = ready();
    e.start_turn("root", json!([{"type":"text","text":"x","text_elements":[]}]), 0).unwrap();
    let w = wires(&drain(&mut e));
    send(&mut e, turn("root", "turn-root", "completed"), 1);
    send(&mut e, json!({"id":w[0]["id"],"result":sample("TurnStartResponse")}), 2);
    assert!(!e.active());
}
#[test]
fn t19_stop_during_initialize_late_response_cannot_revive() {
    let mut e = new();
    let init = wires(&drain(&mut e));
    e.stop(0).unwrap();
    send(&mut e, json!({"id":init[0]["id"],"result":sample("InitializeResponse")}), 1);
    assert_eq!(e.phase(), Phase::Interrupting);
    assert!(wires(&drain(&mut e)).is_empty());
}
#[test]
fn t19_closed_child_never_reopens_pending() {
    let mut e = ready();
    e.know("child").unwrap();
    send(&mut e, json!({"method":"thread/closed","params":{"threadId":"child"}}), 0);
    send(&mut e, req(json!(1), COMMAND, params("child")), 1);
    assert_eq!(e.pending_count(), 0);
    assert_eq!(e.answer(&key(json!(1)), 0, None, 2), Err(Error::Stale));
}

#[test]
fn t22_synthetic_admission_exact_version_os_arch_schema_consent_and_generation() {
    let bytes = b"synthetic experimental artifact";
    let hash = format!("{:x}", Sha256::digest(bytes));
    let tuple = ConsentTuple::expected(&hash);
    let env = LauncherEnvironment::synthetic(41, vec![]);
    let artifact = || PinnedArtifact {
        version: CLI_VERSION,
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        schema_bytes: bytes,
    };
    assert_eq!(check_admission(Some(&hash), artifact(), &tuple, 41, &env, true), Ok(()));
    for bad in [
        PinnedArtifact { version: "0.177.2", ..artifact() },
        PinnedArtifact { os: "other", ..artifact() },
        PinnedArtifact { arch: "other", ..artifact() },
        PinnedArtifact { schema_bytes: b"changed", ..artifact() },
    ] {
        assert_eq!(check_admission(Some(&hash), bad, &tuple, 41, &env, true), Err(Error::VersionUnsupported));
    }
    assert_eq!(
        check_admission(Some(&hash), artifact(), &ConsentTuple::expected("changed"), 41, &env, true),
        Err(Error::ConsentRequired)
    );
    assert_eq!(check_admission(Some(&hash), artifact(), &tuple, 40, &env, true), Err(Error::Stale));
    assert_eq!(check_admission(Some(&hash), artifact(), &tuple, 41, &env, false), Err(Error::Stale));
    assert!(supported_tuple().is_none());
}

#[test]
fn t18_numeric_form_above_2pow53_uses_exact_integer_bounds() {
    let mut p = mcp_params("root");
    p["requestedSchema"] = json!({"type":"object","properties":{"count":{"type":"integer","maximum":9_007_199_254_740_992u64}},"required":["count"]});
    let m = approval::menu(MCP, &p).unwrap();
    assert_eq!(
        approval::input(MCP, &p, &m, 0, Some(json!({"count":9_007_199_254_740_993u64}))),
        Err(Error::InvalidChoice)
    );
    assert!(approval::input(MCP, &p, &m, 0, Some(json!({"count":9_007_199_254_740_992u64}))).is_ok());
}
#[test]
fn t19_child_cancel_never_rewritten_as_parent_cancel() {
    let mut e = active();
    e.know("child").unwrap();
    let p = params("child");
    send(&mut e, req(json!(1), COMMAND, p), 0);
    drain(&mut e);
    e.answer(&key(json!(1)), 1, None, 1).unwrap();
    let w = wires(&drain(&mut e));
    assert_eq!(w.len(), 1);
    assert_eq!(w[0], json!({"id":1,"result":{"decision":"cancel"}}));
    assert_eq!(e.phase(), Phase::Ready);
    assert!(e.active());
}

#[test]
fn t17_human_fallback_ignores_unoffered_persistent_proposals() {
    for extra in [
        json!({"proposedExecpolicyAmendment":["git","status"]}),
        json!({"networkApprovalContext":{"host":"a","protocol":"https"},"proposedNetworkPolicyAmendments":[{"host":"a","action":"allow"}]}),
        json!({"proposedExecpolicyAmendment":["git","status"],"networkApprovalContext":{"host":"a","protocol":"https"},"proposedNetworkPolicyAmendments":[{"host":"a","action":"allow"}]}),
    ] {
        for offered_null in [false, true] {
            for (index, decision) in [(0, "accept"), (1, "cancel")] {
                let mut e = ready();
                let mut p = params("root");
                p["kind"] = json!("humanCommand");
                p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
                if offered_null {
                    p["availableDecisions"] = Value::Null;
                }
                send(&mut e, req(json!(1), COMMAND, p), 0);
                assert_eq!(e.phase(), Phase::Ready);
                let p = e.ledger.get(&RpcId::Number(1)).unwrap();
                assert_eq!(
                    p.menu.choices.iter().map(|c| c.response.clone()).collect::<Vec<_>>(),
                    vec![json!({"decision":"accept"}), json!({"decision":"cancel"})]
                );
                drain(&mut e);
                e.answer(&key(json!(1)), index, None, 1).unwrap();
                assert_eq!(wires(&drain(&mut e)), vec![json!({"id":1,"result":{"decision":decision}})]);
                assert_eq!(e.pending_count(), 0);
                assert_eq!(e.phase(), Phase::Ready);
            }
        }
    }
}
#[test]
fn t19_internal_only_two_methods_dropped_no_ui_ledger_or_activity() {
    let mut e = active();
    for method in ["rawResponse/completed", "rawResponseItem/completed"] {
        let v = json!({"method":method,"params":{"untyped":{"doNotDecode":"synthetic-private-canary"}}});
        send(&mut e, v, 1);
        assert_eq!(e.phase(), Phase::Ready);
        assert!(e.active());
        assert!(drain(&mut e).is_empty());
        assert!(e.ledger.is_empty());
    }
    assert_eq!(e.internal_drop_counts(), [("rawResponse/completed", 1), ("rawResponseItem/completed", 1)]);
    assert_eq!(e.silence, Some(0));
    let v = json!({"method":"unknown-91st-notification","params":{}});
    assert_eq!(e.receive(41, &serde_json::to_vec(&v).unwrap(), 2), Err(Error::Protocol));
}
#[test]
fn t19_internal_params_are_skipped_without_value_or_schema_interpretation() {
    let mut e = active();
    for params in [json!(null), json!("arbitrary internal payload"), json!([1,2,{"unknown":true}])] {
        send(&mut e, json!({"method":"rawResponse/completed","params":params}), 1);
        assert!(drain(&mut e).is_empty());
    }
    // Duplicate nested fields do not get interpreted into a Value for an ignored internal event.
    e.receive(41, br#"{"method":"rawResponseItem/completed","params":{"same":1,"same":2}}"#, 1).unwrap();
    assert_eq!(e.internal_drop_counts()[1].1, 1);
}
#[test]
fn t19_notice_code_and_clear_are_explicit_and_timeout_reason_is_stable() {
    let mut e = active();
    e.tick(300_000).unwrap();
    let a = drain(&mut e);
    assert!(a.iter().any(|a| matches!(a, Action::Ui { event: UiEvent::Notice { code: NoticeCode::Stall, .. } })));
    send(&mut e, delta("root"), 300_001);
    let a = drain(&mut e);
    assert!(a
        .iter()
        .any(|a| matches!(a, Action::Ui { event: UiEvent::Notice { code: NoticeCode::StallCleared, .. } })));
    send(&mut e, req(json!(1), COMMAND, params("root")), 300_001);
    drain(&mut e);
    e.tick(360_001).unwrap();
    assert!(drain(&mut e).iter().any(|a|matches!(a,Action::Ui{event:UiEvent::Closed{reason:CloseReason::Timeout,message:Some(m),..}} if m==TIMEOUT_NOTICE)));
}
#[test]
fn t19_request_carries_exact_rf_session_and_nullable_root_context() {
    let mut e = ready();
    send(&mut e, req(json!(1), COMMAND, params("root")), 0);
    assert!(drain(&mut e).iter().any(|a|matches!(a,Action::Ui{event:UiEvent::Request{session_id,root_thread_id:Some(root),..}} if session_id=="s_00000000000000000000000000000000"&&root=="root")));
    let mut e = new();
    drain(&mut e);
    send(&mut e, req(json!(1), COMMAND, params("unknown")), 0);
    assert!(drain(&mut e)
        .iter()
        .any(|a| matches!(a, Action::Ui { event: UiEvent::Request { root_thread_id: None, .. } })));
}

#[test]
fn t20_driver_refreshes_monotonic_clock_after_wait_for_receipt_and_timeout() {
    let clock = std::rc::Rc::new(std::cell::Cell::new(0));
    let fake = Fake {
        incoming: VecDeque::from([process::Frame::Line(
            serde_json::to_vec(&req(json!(1), COMMAND, params("root"))).unwrap(),
        )]),
        clock: Some(clock.clone()),
        receive_at: 45_000,
        ..Fake::default()
    };
    let mut d = driver::Driver::new(active(), fake);
    let ui = d.step_with_clock(|| clock.get(), Duration::from_secs(300)).unwrap();
    assert!(ui.iter().any(|u| matches!(u, UiEvent::Request { deadline_ms: 105_000, .. })));
    assert_eq!(d.engine.pending_count(), 1);

    // The same API must expire a received pending request on the wake itself,
    // without needing an extra scheduler step. No real sleep in either branch.
    let mut e = ready();
    send(&mut e, req(json!(1), COMMAND, params("root")), 0);
    let fake = Fake { clock: Some(clock.clone()), receive_at: 60_000, ..Fake::default() };
    clock.set(1);
    let mut d = driver::Driver::new(e, fake);
    let ui = d.step_with_clock(|| clock.get(), Duration::from_secs(60)).unwrap();
    assert!(ui.iter().any(|u| matches!(u, UiEvent::Closed { reason: CloseReason::Timeout, .. })));
    assert_eq!(d.engine.pending_count(), 0);
}

// GUARD3 fix1 regressions. All payloads and processes are synthetic.
#[test]
fn fix1_m1_unobserved_detach_is_unverified_not_clean() {
    // READY -> GO -> SPAWNED -> EXIT handshake deliberately keeps the leader alive
    // until the fixture identity is checked. No elapsed sleep stands in for reparenting.
    let code = "import os,subprocess,sys\nprint('READY',flush=True)\nsys.stdin.readline()\np=subprocess.Popen(['/bin/sleep','30'],start_new_session=True,stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)\nprint('SPAWNED',p.pid,os.getpid(),flush=True)\nsys.stdin.readline()\n";
    let mut command = std::process::Command::new("/usr/bin/python3");
    command.args(["-u", "-c", code]).env_clear();
    let mut p = process::OwnedProcess::fake(command).unwrap();
    assert!(matches!(p.receive(Duration::from_secs(5)).unwrap(), Some(process::Frame::Line(line)) if line == b"READY"));
    p.send(0, b"GO".to_vec()).unwrap();
    let limit = std::time::Instant::now() + Duration::from_secs(5);
    let line = loop {
        assert!(std::time::Instant::now() < limit, "SPAWNED handshake timed out");
        if let Some(process::Frame::Line(line)) = p.receive(Duration::from_millis(20)).unwrap() {
            break String::from_utf8(line).unwrap();
        }
    };
    let fields: Vec<_> = line.split_whitespace().collect();
    assert_eq!(fields.len(), 3);
    assert_eq!(fields[0], "SPAWNED");
    let pid = fields[1].parse::<u32>().unwrap();
    let leader = fields[2].parse::<u32>().unwrap();
    assert!(pid > 1 && leader > 1 && pid != leader && pid != std::process::id());
    struct OwnChild(u32);
    impl Drop for OwnChild {
        fn drop(&mut self) {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-KILL", &self.0.to_string()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
    let _own_child = OwnChild(pid);
    assert!(!p.leader_exited().unwrap(), "leader must await EXIT handshake");
    p.send(1, b"EXIT".to_vec()).unwrap();
    let limit = std::time::Instant::now() + Duration::from_secs(5);
    while !p.leader_exited().unwrap() {
        assert!(std::time::Instant::now() < limit, "leader did not exit");
        std::thread::sleep(Duration::from_millis(5));
    }
    let parent = std::process::Command::new("/bin/ps").args(["-o", "ppid=", "-p", &pid.to_string()]).output().unwrap();
    assert!(parent.status.success());
    let parent = String::from_utf8(parent.stdout).unwrap().trim().parse::<u32>().unwrap();
    assert!(parent > 0 && parent != leader, "owned fixture child must have reparented");
    let _ = p.terminate();
    let _ = p.kill();
    let outcome = p.join(Duration::from_secs(2));
    let alive = std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(alive);
    assert_eq!(outcome, Err(Error::CleanupUnverified));
    assert!(p.known_resources_reaped());
}
#[test]
fn fix1_m1_driver_blocks_discard_after_unverified_join() {
    let mut e = active();
    e.stop(0).unwrap();
    let fake = Fake { join_unverified: true, ..Fake::default() };
    let mut d = driver::Driver::new(e, fake);
    let mut events = vec![];
    for now in [0, 10_000, 12_000, 14_000] {
        events.extend(d.step(now, Duration::ZERO).unwrap());
    }
    assert_eq!(d.engine.phase(), Phase::Failed);
    assert!(!d.engine.can_send());
    assert_eq!(d.engine.cleaned(true, true, 14_001), Err(Error::CleanupUnverified));
    assert!(events.iter().any(|u| matches!(u, UiEvent::Error{code,..} if code=="codex_cleanup_incomplete")));
    assert!(!events.iter().any(|u| matches!(u, UiEvent::Discarded { .. })));
}
fn fix1_input_request() -> Value {
    json!({"threadId":"root","turnId":"turn-root","itemId":"q","questions":[{"id":"q1","header":"h","question":"q","isSecret":false,"options":null}],"isBlocking":true})
}
#[test]
fn fix1_m2_oversized_answer_preserves_pending_deadline_and_retry() {
    let mut e = ready();
    send(&mut e, req(json!(10), INPUT, fix1_input_request()), 0);
    drain(&mut e);
    let deadline = e.ledger[&RpcId::Number(10)].deadline;
    assert_eq!(
        e.answer(&key(json!(10)), 0, Some(json!({"q1":{"answers":["x".repeat(LINE_MAX)]}})), 1),
        Err(Error::Limit)
    );
    assert_eq!(e.pending_count(), 1);
    assert_eq!(e.ledger[&RpcId::Number(10)].delivery, Delivery::NotAttempted);
    assert_eq!(e.ledger[&RpcId::Number(10)].deadline, deadline);
    assert!(drain(&mut e).is_empty());
    e.answer(&key(json!(10)), 0, Some(json!({"q1":{"answers":["small"]}})), 2).unwrap();
    assert_eq!(wires(&drain(&mut e)), vec![json!({"id":10,"result":{"answers":{"q1":{"answers":["small"]}}}})]);
}
#[test]
fn fix1_m2_queue_and_closed_reservation_are_atomic() {
    let mut e = ready();
    let id = json!("r".repeat(256));
    send(&mut e, req(id.clone(), COMMAND, params("root")), 0);
    drain(&mut e);
    let available = QUEUE_SHARE_MAX - 65536 - e.buffered_bytes();
    e.ui(UiEvent::Activity {
        origin: ActivityOrigin::Notification,
        generation: 41,
        method: "synthetic".into(),
        params: json!({"p":"x".repeat(available-200)}),
    })
    .unwrap();
    let before = e.buffered_bytes();
    assert_eq!(e.answer(&key(id.clone()), 0, None, 1), Err(Error::Limit));
    assert_eq!(e.buffered_bytes(), before);
    assert_eq!(e.pending_count(), 1);
    assert_eq!(e.ledger[&RpcId::parse(&id).unwrap()].delivery, Delivery::NotAttempted);
    assert!(wires(&drain(&mut e)).is_empty());
    e.answer(&key(id.clone()), 0, None, 2).unwrap();
    assert_eq!(wires(&drain(&mut e)).len(), 1);
}
#[test]
fn fix1_m3_cleanup_large_requests_are_bounded_summaries() {
    let mut e = active();
    e.stop(0).unwrap();
    drain(&mut e);
    for id in 0..8 {
        let mut p = params("root");
        p["command"] = json!("x".repeat(700_000));
        send(&mut e, req(json!(id), COMMAND, p), 1);
        assert!(e.buffered_bytes() <= QUEUE_SHARE_MAX);
    }
    let actions = drain(&mut e);
    assert_eq!(wires(&actions).len(), 8);
    assert!(!actions.iter().any(|a| matches!(a, Action::Ui { event: UiEvent::Request { .. } })));
    assert_eq!(e.pending_count(), 0);
}
#[test]
fn fix1_m3_hard_cap_all_phases_and_resource_abort() {
    for phase in [Phase::Ready, Phase::Interrupting, Phase::Terminating, Phase::Killing, Phase::Joining, Phase::Failed]
    {
        let mut e = ready();
        e.phase = phase;
        let mut limited = false;
        for _ in 0..8 {
            if e.ui(UiEvent::Activity {
                origin: ActivityOrigin::Notification,
                generation: 41,
                method: "synthetic".into(),
                params: json!({"p":"x".repeat(700_000)}),
            })
            .is_err()
            {
                limited = true;
                break;
            }
        }
        assert!(limited);
        assert!(e.buffered_bytes() <= QUEUE_SHARE_MAX);
    }
    let mut e = active();
    assert_eq!(e.receive(41, &vec![b'x'; LINE_MAX + 1], 1), Err(Error::Limit));
    assert_eq!(e.phase(), Phase::Killing);
    assert!(e.buffered_bytes() <= QUEUE_SHARE_MAX);
    let a = drain(&mut e);
    assert!(a.iter().any(|a| matches!(a, Action::Kill)));
    assert!(a.iter().any(|a| matches!(a,Action::Ui{event:UiEvent::Error{code,..}} if code=="codex_resource_limit")));
}
#[test]
fn fix1_m4_driver_preserves_fault_and_receive_error_reasons() {
    for error in [Error::Limit, Error::Transport] {
        for from_result in [false, true] {
            let fake = if from_result {
                Fake { receive_error: Some(error), ..Fake::default() }
            } else {
                Fake { incoming: VecDeque::from([process::Frame::Fault(error)]), ..Fake::default() }
            };
            let mut d = driver::Driver::new(active(), fake);
            let ui = d.step(0, Duration::ZERO).unwrap();
            assert!(ui.iter().any(|u| matches!(u,UiEvent::Error{code,..} if code==error.code())));
            assert!(!d.engine.can_send());
        }
    }
    let mut d =
        driver::Driver::new(active(), Fake { incoming: VecDeque::from([process::Frame::Eof]), ..Fake::default() });
    assert!(!d.step(0, Duration::ZERO).unwrap().iter().any(|u| matches!(u, UiEvent::Error { .. })));
}
#[test]
fn fix1_m5_empty_mcp_required_or_unsupported_assertion_never_accepts() {
    for schema in [
        json!({"type":"object","properties":{},"required":["requiredToken"]}),
        json!({"type":"object","properties":{"present":{"type":"string"}},"required":["missing"]}),
        json!({"type":"object","properties":{},"required":["requiredToken"],"additionalProperties":false}),
        json!({"type":"object","properties":{},"allOf":[{"required":["requiredToken"]}]}),
        json!({"type":"object","properties":{},"not":{}}),
    ] {
        let mut p = mcp_params("root");
        p["requestedSchema"] = schema;
        // Pin decoder permits required on an otherwise empty form. Unsupported additional
        // schema assertions are also checked directly, as pin may reject them at the wire.
        assert!(matches!(approval::menu(MCP, &p), Err(Error::Unsupported)));
        if Document::Requests.validate(&req(json!(19), MCP, p.clone())) {
            let mut e = ready();
            send(&mut e, req(json!(19), MCP, p), 0);
            let w = wires(&drain(&mut e));
            assert_eq!(
                w,
                vec![json!({"id":19,"error":{"code":-32601,"message":"RF Code does not support this request"}})]
            );
            assert_eq!(e.pending_count(), 0);
        }
    }
    let mut p = mcp_params("root");
    p["requestedSchema"]["required"] = json!([]);
    let menu = approval::menu(MCP, &p).unwrap();
    assert!(!menu.form);
    assert_eq!(menu.choices.len(), 4);
    assert_eq!(approval::input(MCP, &p, &menu, 1, None).unwrap()["_meta"]["persist"], "session");
}
#[test]
fn fix1_l1_post_publish_sync_failure_is_uncertain_and_not_admission() {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::temp_dir().join(format!("forge-fix1-consent-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = consent::ConsentStore::new(&path).unwrap();
    let tuple = ConsentTuple::expected("synthetic");
    store.inject_directory_sync_failure(true);
    assert_eq!(store.set(&tuple, true), Ok(consent::CommitOutcome::PublishedUncertain));
    assert!(!store.accepted(&tuple));
    let published: Value = serde_json::from_slice(&std::fs::read(path.join("codex-c2-consent.json")).unwrap()).unwrap();
    assert_eq!(published["accepted"], true);
    store.inject_directory_sync_failure(false);
    assert!(!store.accepted(&tuple)); // same instance cannot turn uncertain into admission.
    let reopened = consent::ConsentStore::new(&path).unwrap();
    reopened.inject_directory_sync_failure(true);
    assert!(!reopened.accepted(&tuple));
    reopened.inject_directory_sync_failure(false);
    assert!(reopened.accepted(&tuple)); // successful recovery barrier.
    assert_eq!(store.set(&tuple, true), Ok(consent::CommitOutcome::Durable));
    assert!(store.accepted(&tuple));
    store.inject_directory_sync_failure(true);
    assert_eq!(store.set(&tuple, false), Ok(consent::CommitOutcome::PublishedUncertain));
    assert!(!store.accepted(&tuple));
    store.inject_directory_sync_failure(false);
    assert_eq!(store.set(&tuple, false), Ok(consent::CommitOutcome::Durable));
    assert!(!store.accepted(&tuple));
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn fix1_m3_repeated_overflow_cannot_extend_cleanup_deadline() {
    let mut e = active();
    let _: Result<(), Error> = e.fail(Error::Limit);
    let deadline = e.cleanup_deadline;
    for now in [1, 500, 1500, 1999] {
        e.receive(41, &vec![b'x'; LINE_MAX + 1], now).unwrap_err();
        assert_eq!(e.cleanup_deadline, deadline);
        assert!(e.buffered_bytes() <= QUEUE_SHARE_MAX);
    }
    e.tick(deadline).unwrap();
    assert_eq!(e.phase(), Phase::Joining);
    let join_deadline = e.cleanup_deadline;
    e.receive(41, &vec![b'x'; LINE_MAX + 1], deadline + 1).unwrap_err();
    assert_eq!(e.phase(), Phase::Joining);
    assert_eq!(e.cleanup_deadline, join_deadline);
    assert!(drain(&mut e).iter().any(|a| matches!(a, Action::Join)));
}

fn fix2_saturated_notifications() -> Engine {
    let mut e = ready();
    send(&mut e, req(json!("r".repeat(256)), COMMAND, params("root")), 0);
    drain(&mut e);
    let limit = QUEUE_SHARE_MAX - 65536 - 200;
    while e.buffered_bytes() < limit {
        let mut v = delta("root");
        v["params"]["delta"] = json!("");
        let overhead = serde_json::to_vec(&Action::Ui {
            event: UiEvent::Activity {
                origin: ActivityOrigin::Notification,
                generation: 41,
                method: "item/agentMessage/delta".into(),
                params: v["params"].clone(),
            },
        })
        .unwrap()
        .len();
        let left = limit - e.buffered_bytes();
        assert!(left >= overhead);
        v["params"]["delta"] = json!("x".repeat((left - overhead).min(600_000)));
        let bytes = serde_json::to_vec(&v).unwrap();
        assert!(bytes.len() <= LINE_MAX);
        assert!(Document::Notifications.validate(&v));
        e.receive(41, &bytes, 1).unwrap();
    }
    e
}
#[test]
fn fix2_m1_automatic_deadline_and_stop_reservation_failure_aborts_bounded() {
    for timeout in [true, false] {
        let mut e = fix2_saturated_notifications();
        let result = if timeout { e.tick(60_000) } else { e.stop(1) };
        assert_eq!(result, Err(Error::Limit));
        assert_eq!(e.phase(), Phase::Killing);
        assert_eq!(e.pending_count(), 0);
        assert!(!e.can_send());
        assert!(e.buffered_bytes() <= QUEUE_SHARE_MAX);
        assert!(e.ledger.values().all(|p| p.delivery == Delivery::Undelivered));
        let actions = drain(&mut e);
        assert!(actions.iter().any(|a| matches!(a, Action::Kill)));
        assert!(wires(&actions).is_empty()); // no false terminal answer
    }
}
#[test]
fn fix2_m1_driver_drains_timeout_fault_and_eof_without_wedging() {
    for frame in [None, Some(process::Frame::Eof), Some(process::Frame::Fault(Error::Transport))] {
        let kills = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut fake = Fake { kill_count: Some(kills.clone()), ..Fake::default() };
        fake.incoming.extend(frame);
        let mut d = driver::Driver::new(fix2_saturated_notifications(), fake);
        let ui = d.step(60_000, Duration::ZERO).unwrap();
        assert!(ui.iter().any(|u| matches!(u, UiEvent::Error { code, .. } if code == "codex_resource_limit")));
        assert_eq!(d.engine.phase(), Phase::Killing);
        assert_eq!(d.engine.pending_count(), 0);
        assert_eq!(d.engine.buffered_bytes(), 0);
        assert!(kills.get() > 0);
        let deadline = d.engine.next_deadline();
        d.step(60_001, Duration::ZERO).unwrap();
        assert_eq!(d.engine.next_deadline(), deadline);
        d.step(62_000, Duration::ZERO).unwrap();
        assert_eq!(d.engine.phase(), Phase::Joining);
        d.step(64_000, Duration::ZERO).unwrap();
        assert_eq!(d.engine.phase(), Phase::Failed);
        assert!(d.engine.next_deadline().is_none());
    }
}
#[test]
fn fix2_m1_small_retry_at_original_deadline_remains_stale() {
    let mut e = ready();
    send(&mut e, req(json!(123), INPUT, fix1_input_request()), 0);
    drain(&mut e);
    assert_eq!(
        e.answer(&key(json!(123)), 0, Some(json!({"q1":{"answers":["x".repeat(LINE_MAX)]}})), 59_999),
        Err(Error::Limit)
    );
    assert_eq!(e.pending_count(), 1);
    assert_eq!(e.answer(&key(json!(123)), 0, Some(json!({"q1":{"answers":["small"]}})), 60_000), Err(Error::Stale));
    assert_eq!(wires(&drain(&mut e)), vec![json!({"id":123,"result":{"answers":{}}})]);
}
#[test]
fn fix2_m2_internal_errors_stay_in_closed_wire_code_set() {
    let allowed = [
        "codex_protocol_incompatible",
        "codex_request_unsupported",
        "codex_invalid_choice",
        "codex_resource_limit",
        "codex_clock_error",
        "codex_transport_error",
        "codex_cleanup_incomplete",
        "codex_stale",
        "codex_version_unsupported",
        "codex_consent_required",
        "connection_busy",
    ];
    for error in [
        Error::Disabled,
        Error::VersionUnsupported,
        Error::ConsentRequired,
        Error::Stale,
        Error::Protocol,
        Error::Unsupported,
        Error::InvalidChoice,
        Error::Limit,
        Error::Clock,
        Error::Transport,
        Error::Cleanup,
        Error::CleanupUnverified,
        Error::Busy,
    ] {
        assert!(allowed.contains(&error.code()));
    }
    assert_eq!(Error::CleanupUnverified.code(), Error::Cleanup.code());
    fix1_m1_driver_blocks_discard_after_unverified_join();
}
#[test]
fn fix2_consent_handler_durable_only_and_uncertain_blocks() {
    use crate::io::HandlerError;
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::temp_dir().join(format!("forge-fix2-consent-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = consent::ConsentStore::new(&path).unwrap();
    let tuple = ConsentTuple::expected("synthetic");
    let params = json!({"tuple":tuple,"accepted":true});
    assert_eq!(store.handle_set(params.clone(), None, 0), Err(HandlerError::Connection("codex_version_unsupported")));
    assert!(!path.join("codex-c2-consent.json").exists());
    let mut invalid = params.clone();
    invalid["extra"] = json!(true);
    assert_eq!(
        store.handle_set_synthetic(invalid, &tuple, None, 0),
        Err(HandlerError::InvalidParamsCode("codex_protocol_incompatible"))
    );
    let other = ConsentTuple::expected("wrong");
    assert_eq!(
        store.handle_set_synthetic(params.clone(), &other, None, 0),
        Err(HandlerError::Connection("codex_consent_required"))
    );
    assert_eq!(store.handle_set_synthetic(params.clone(), &tuple, None, 0), Ok(params.clone()));
    assert!(store.accepted(&tuple));
    store.inject_directory_sync_failure(true);
    let mut e = ready();
    assert!(e.can_send());
    let error = store.handle_set_synthetic(params.clone(), &tuple, Some(&mut e), 0).unwrap_err();
    assert_eq!(error.code(), -32004);
    assert_eq!(error.data(), Some("codex_consent_required"));
    assert!(!e.can_send());
    assert!(!store.accepted(&tuple));
    store.inject_directory_sync_failure(false);
    assert!(!store.accepted(&tuple));
    assert_eq!(store.handle_set_synthetic(params.clone(), &tuple, None, 0), Ok(params));
    assert!(store.accepted(&tuple));
    for uncertain in [false, true] {
        let mut e = ready();
        store.inject_directory_sync_failure(uncertain);
        let params = json!({"tuple":tuple,"accepted":false});
        let result = store.handle_set_synthetic(params.clone(), &tuple, Some(&mut e), 0);
        assert_eq!(
            result,
            if uncertain { Err(HandlerError::Connection("codex_consent_required")) } else { Ok(params) }
        );
        assert!(!e.can_send());
        assert!(!e.auth_valid);
        assert!(!store.accepted(&tuple));
    }
    std::fs::remove_dir_all(path).unwrap();
}
#[test]
fn fix2_consent_handler_prepublication_failure_also_blocks() {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::temp_dir().join(format!("forge-fix2-prepublish-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = consent::ConsentStore::new(&path).unwrap();
    std::fs::remove_dir(&path).unwrap();
    let tuple = ConsentTuple::expected("synthetic");
    let mut e = ready();
    assert!(e.can_send());
    let error =
        store.handle_set_synthetic(json!({"tuple":tuple,"accepted":true}), &tuple, Some(&mut e), 0).unwrap_err();
    assert_eq!(error.code(), -32004);
    assert_eq!(error.data(), Some("codex_consent_required"));
    assert!(!e.can_send());
    assert!(!store.accepted(&tuple));
}
