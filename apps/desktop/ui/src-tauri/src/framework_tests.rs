//! Dynamic pinned framework/actual AppManifest tests with MockRuntime (not WebKit GUI tests).
use tauri::{
    ipc::{CallbackFn, InvokeBody, InvokeResponseBody, JavaScriptChannelId},
    test::{INVOKE_KEY, get_ipc_response, mock_builder},
    webview::InvokeRequest,
};
fn context() -> tauri::Context<tauri::test::MockRuntime> {
    tauri::generate_context!()
}
fn request(cmd: &str, body: InvokeBody, id: Option<u32>) -> InvokeRequest {
    request_with(cmd, body, id, super::transport::ISOLATION_ENVELOPE_CONTENT_TYPE)
}
/// The shape Tauri hands to a command under the isolation pattern: the outer header of the
/// encrypted JSON envelope, with the decrypted raw body (tauri 2.13.0 src/ipc/protocol.rs:460-541).
fn request_with(cmd: &str, body: InvokeBody, id: Option<u32>, content_type: &'static str) -> InvokeRequest {
    let mut headers = tauri::http::HeaderMap::new();
    headers.insert("content-type", tauri::http::HeaderValue::from_static(content_type));
    if let Some(id) = id {
        headers.insert("Tauri-Channel-Id", tauri::http::HeaderValue::from_str(&id.to_string()).unwrap());
    }
    InvokeRequest {
        cmd: cmd.into(),
        callback: CallbackFn(1),
        error: CallbackFn(2),
        url: "tauri://localhost".parse().unwrap(),
        body,
        headers,
        invoke_key: INVOKE_KEY.into(),
    }
}
#[test]
fn real_manifest_large_channel_thresholds_and_fetch_isolation() {
    let app = mock_builder()
        .invoke_handler(|invoke| {
            if invoke.message.command() != "rf_ui_resync" {
                invoke.resolver.reject("unexpected");
                return true;
            }
            let result = super::transport::decode_raw::<super::Input<rf_ui_core::dto::ResyncRequest>>(
                "rf_ui_resync",
                invoke.message.headers().get("content-type").and_then(|v| v.to_str().ok()),
                invoke.message.payload(),
            );
            match result {
                Ok(_) => invoke.resolver.resolve(true),
                Err(_) => invoke.resolver.reject("invalidRequest"),
            };
            true
        })
        .build(context())
        .unwrap();
    let main = tauri::WebviewWindowBuilder::new(&app, "main", Default::default()).build().unwrap();
    let foreign = tauri::WebviewWindowBuilder::new(&app, "foreign", Default::default()).build().unwrap();
    let channel: tauri::ipc::Channel<InvokeResponseBody> =
        "__CHANNEL__:91".parse::<JavaScriptChannelId>().unwrap().channel_on(main.as_ref().clone());
    let fetch = "plugin:__TAURI_CHANNEL__|fetch";
    // 8191 JSON bytes are direct; 8192 JSON bytes allocate queue id 0.
    channel.send(InvokeResponseBody::Json(serde_json::to_string(&"x".repeat(8189)).unwrap())).unwrap();
    assert!(get_ipc_response(&main, request(fetch, InvokeBody::Json(serde_json::Value::Null), Some(0))).is_err());
    channel.send(InvokeResponseBody::Json(serde_json::to_string(&"x".repeat(8190)).unwrap())).unwrap();
    assert!(get_ipc_response(&foreign, request(fetch, InvokeBody::Json(serde_json::Value::Null), Some(0))).is_err());
    let body = get_ipc_response(&main, request(fetch, InvokeBody::Json(serde_json::Value::Null), Some(0))).unwrap();
    assert_eq!(body.deserialize::<String>().unwrap().len(), 8190);
    assert!(get_ipc_response(&main, request(fetch, InvokeBody::Json(serde_json::Value::Null), Some(0))).is_err());
    // Raw is only a negative/framework witness. RF product channel is JSON.
    channel.send(InvokeResponseBody::Raw(vec![1; 1023])).unwrap();
    assert!(get_ipc_response(&main, request(fetch, InvokeBody::Json(serde_json::Value::Null), Some(1))).is_err());
    channel.send(InvokeResponseBody::Raw(vec![1; 1024])).unwrap();
    let body = get_ipc_response(&main, request(fetch, InvokeBody::Json(serde_json::Value::Null), Some(1))).unwrap();
    assert!(matches!(body,InvokeResponseBody::Raw(ref bytes)if bytes.len()==1024));
    // A real serialized controller snapshot >8192B uses the same ACL exception successfully.
    let mut controller = rf_ui_core::Controller::new(1, 0);
    let envelope = controller.attach(1, rf_ui_core::dto::AttachRequest { protocol_version: 1 }).unwrap();
    let mut snapshot = serde_json::to_value(envelope).unwrap();
    snapshot["event"]["snapshot"]["messages"] =
        serde_json::json!([{"handle":"safe","role":"assistant","content":{"kind":"text","text":"x".repeat(20000)}}]);
    let json = serde_json::to_string(&snapshot).unwrap();
    assert!(json.len() > 8192);
    channel.send(InvokeResponseBody::Json(json)).unwrap();
    let fetched = get_ipc_response(&main, request(fetch, InvokeBody::Json(serde_json::Value::Null), Some(2))).unwrap();
    assert_eq!(fetched.deserialize::<serde_json::Value>().unwrap(), snapshot);
    assert!(get_ipc_response(&main, request(fetch, InvokeBody::Json(serde_json::Value::Null), None)).is_err());
    for command in ["unknown", "plugin:fs|read_file", "plugin:__TAURI_CHANNEL__|other"] {
        assert!(get_ipc_response(&main, request(command, InvokeBody::Json(serde_json::Value::Null), None)).is_err());
    }
    let raw = InvokeBody::Raw(br#"{"request":{"viewEpoch":"1","attachGeneration":"1"}}"#.to_vec());
    assert!(
        get_ipc_response(&main, request("rf_ui_resync", raw.clone(), None)).unwrap().deserialize::<bool>().unwrap()
    );
    assert!(get_ipc_response(&foreign, request("rf_ui_resync", raw, None)).is_err());
    assert!(get_ipc_response(&main, request("rf_ui_resync", InvokeBody::Json(serde_json::Value::Null), None)).is_err());
}

#[test]
fn bug_g51_1_isolation_shaped_attach_is_accepted() {
    // Real-like attach: the exact body the web sends (src/bridge/raw.ts) with the outer header that
    // the isolation pattern sets. Before the fix this was InvalidRequest and the UI stayed on
    // "RF Code did not receive a response" at every launch.
    let app = mock_builder()
        .invoke_handler(|invoke| {
            let result = super::transport::decode_raw::<super::AttachInput>(
                invoke.message.command(),
                invoke.message.headers().get("content-type").and_then(|v| v.to_str().ok()),
                invoke.message.payload(),
            );
            match result.and_then(|input| super::transport::channel_id(&input.channel).map(|_| input)) {
                Ok(input) => invoke.resolver.resolve(input.request.protocol_version),
                Err(_) => invoke.resolver.reject("invalidRequest"),
            };
            true
        })
        .build(context())
        .unwrap();
    let main = tauri::WebviewWindowBuilder::new(&app, "main", Default::default()).build().unwrap();
    let body = br#"{"request":{"protocolVersion":1},"channel":"__CHANNEL__:7"}"#.to_vec();
    let reply = get_ipc_response(&main, request("rf_ui_attach", InvokeBody::Raw(body.clone()), None)).unwrap();
    assert_eq!(reply.deserialize::<u32>().unwrap(), 1);
    // Fail closed without the isolation envelope, and for a JSON (non-raw) body.
    for ct in ["application/octet-stream", "text/plain"] {
        assert!(
            get_ipc_response(&main, request_with("rf_ui_attach", InvokeBody::Raw(body.clone()), None, ct)).is_err()
        );
    }
    let json = serde_json::from_slice::<serde_json::Value>(&body).unwrap();
    assert!(get_ipc_response(&main, request("rf_ui_attach", InvokeBody::Json(json), None)).is_err());
}

#[test]
fn bug_g51_1_isolation_pattern_is_pinned() {
    // ISOLATION_ENVELOPE_CONTENT_TYPE is only the header Tauri puts on the isolation envelope.
    // If tauri.conf.json (or a TAURI_CONFIG override) stops using the isolation pattern from
    // src/isolation, that header changes and every raw command would fail closed again, so this
    // pins the pattern that the transport policy was written for (GUARD BUG-G51-1 L-2).
    let context = context();
    match &context.config().app.security.pattern {
        tauri::utils::config::PatternKind::Isolation { dir } => {
            assert_eq!(dir, std::path::Path::new("../src/isolation"));
        }
        other => panic!("tauri.conf.json must use the isolation pattern, found {other:?}"),
    }
    // GUARD m2 L-2: the header value itself is not pinned here (that was a constant compared with
    // itself). A Tauri update that changes the envelope header is caught only by the real-app
    // attach smoke, which the release checklist requires on every Tauri bump
    // (docs/release/desktop-ui-checklist.md).
}

#[test]
fn unfetched_real_framework_bodies_cannot_recycle_credit_with_forged_seq() {
    use rf_ui_core::{
        credit::Credit,
        dto::{ChannelAckRequest, ChannelReceipt, ChannelState, Decimal, ReceiptToken},
    };
    let app = mock_builder().build(context()).unwrap();
    let main = tauri::WebviewWindowBuilder::new(&app, "main", Default::default()).build().unwrap();
    let channel: tauri::ipc::Channel<InvokeResponseBody> =
        "__CHANNEL__:92".parse::<JavaScriptChannelId>().unwrap().channel_on(main.as_ref().clone());
    let mut credit = Credit::new();
    credit.attach(Decimal(1)).unwrap();
    let mut sent = 0usize;
    for seq in 1..=129 {
        if let Some(token) = credit.reserve(seq, 8192, false).unwrap() {
            let mut payload = serde_json::json!({"seq":seq.to_string(),"receiptToken":token,"padding":""});
            let overhead = serde_json::to_vec(&payload).unwrap().len();
            payload["padding"] = serde_json::json!("x".repeat(8192 - overhead));
            let json = serde_json::to_string(&payload).unwrap();
            assert_eq!(json.len(), 8192);
            channel.send(InvokeResponseBody::Json(json)).unwrap();
            sent += 1;
        }
        let forged = ChannelAckRequest {
            view_epoch: Decimal(1),
            attach_generation: Decimal(1),
            receipts: vec![ChannelReceipt { seq: Decimal(seq), receipt_token: ReceiptToken::from_entropy([0; 16]) }],
        };
        assert!(credit.ack(&forged).is_err());
    }
    assert_eq!(sent, 63);
    assert_eq!(credit.outstanding(), (516096, 63));
    // Fetch only the newest actual body; its proof reclaims exactly one, not the 62 older bodies.
    let newest = get_ipc_response(
        &main,
        request("plugin:__TAURI_CHANNEL__|fetch", InvokeBody::Json(serde_json::Value::Null), Some(62)),
    )
    .unwrap()
    .deserialize::<serde_json::Value>()
    .unwrap();
    let proof = serde_json::from_value::<ChannelReceipt>(
        serde_json::json!({"seq":newest["seq"],"receiptToken":newest["receiptToken"]}),
    )
    .unwrap();
    credit
        .ack(&ChannelAckRequest { view_epoch: Decimal(1), attach_generation: Decimal(1), receipts: vec![proof] })
        .unwrap();
    assert_eq!(credit.outstanding(), (62 * 8192, 62));
    let mut actual = 0usize;
    for id in 0..62 {
        let body = get_ipc_response(
            &main,
            request("plugin:__TAURI_CHANNEL__|fetch", InvokeBody::Json(serde_json::Value::Null), Some(id)),
        )
        .unwrap();
        let InvokeResponseBody::Json(json) = body else { panic!("JSON expected") };
        actual += json.len();
    }
    assert_eq!(actual, credit.outstanding().0);
    let mut credit = Credit::new();
    credit.attach(Decimal(1)).unwrap();
    for seq in 1..=3 {
        credit.reserve(seq, 262144, false).unwrap().unwrap();
    }
    assert!(!credit.required_snapshot(262144));
    assert_eq!(credit.state(), ChannelState::ReplaceRequired);
}

#[test]
fn native_recovery_menu_names_match_the_approved_pixel_hint() {
    let expected = "Choose Recover Display from the View menu. Your conversations are not affected.";
    assert_eq!(
        format!(
            "Choose {} from the {} menu. Your conversations are not affected.",
            super::RECOVERY_ITEM_TITLE,
            super::RECOVERY_MENU_TITLE
        ),
        expected
    );
}
