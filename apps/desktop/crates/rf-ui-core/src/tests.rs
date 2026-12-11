use crate::{ledger::*, projection::*, *};

fn cmd(l: &Ledger, n: u64, target: &str) -> UiCommand {
    UiCommand::ProjectChoose(ActionRequest {
        context: ActionContext {
            view_epoch: l.epoch(),
            client_action_id: Token::new(&format!("{}.{n}", l.namespace().as_str())).unwrap(),
            target_handle: Token::new(target).unwrap(),
            revision: Decimal(1),
        },
    })
}
fn ledger() -> Ledger {
    let mut l = Ledger::new(7, 0);
    l.attach(7).unwrap();
    l
}
fn terminal(l: &mut Ledger, id: Handle, sequence: u64) -> Settled {
    assert!(l.settle(id, Outcome::Completed, None, sequence));
    l.terminal(id, sequence).unwrap()
}
fn ack(l: &mut Ledger, t: &Settled) -> Result<(), RejectCode> {
    l.ack(
        7,
        &AckRequest {
            view_epoch: l.epoch(),
            acknowledgements: vec![Acknowledgement { op_id: t.op_id, ack_token: t.ack_token }],
        },
    )
}

#[test]
fn strict_typed_decode_rejects_duplicates_unknowns_bad_numbers_and_raw_responses() {
    assert!(decode::<AttachRequest>(br#"{"protocolVersion":1,"protocolVersion":1}"#).is_err());
    assert!(decode::<AttachRequest>(br#"{"protocolVersion":1,"params":{}}"#).is_err());
    for s in ["0", "9007199254740993", "18446744073709551615"] {
        let encoded = format!("\"{s}\"");
        let n: Decimal = decode(encoded.as_bytes()).unwrap();
        assert_eq!(serde_json::to_string(&n).unwrap(), encoded);
    }
    for s in ["01", "+1", "-1", "18446744073709551616"] {
        assert!(decode::<Decimal>(format!("\"{s}\"").as_bytes()).is_err());
    }
    assert!(decode::<Decimal>(b"1").is_err());
    assert!(decode::<AttachRequest>(&vec![b' '; REQUEST_BYTES + 1]).is_err());
    let text=br#"{"context":{"viewEpoch":"1","clientActionId":"ns.1","targetHandle":"x","revision":"1"},"text":"hi","model":null}"#;
    assert!(decode::<PromptRequest>(text).is_err(), "default omits model entirely");
}
#[test]
fn canonical_digest_excludes_transport_but_binds_kind_target_revision_and_arguments() {
    let l = ledger();
    let a = cmd(&l, 1, "target");
    let mut b = a.clone();
    if let UiCommand::ProjectChoose(b) = &mut b {
        b.context.view_epoch = Decimal(99);
        b.context.client_action_id = Token::new("new.9").unwrap();
    }
    assert_eq!(a.digest().unwrap(), b.digest().unwrap());
    for change in 0..3 {
        let mut c = a.clone();
        if let UiCommand::ProjectChoose(c) = &mut c {
            match change {
                0 => c.context.target_handle = Token::new("other").unwrap(),
                1 => c.context.revision = Decimal(2),
                _ => {}
            }
        }
        if change == 2 {
            c = UiCommand::ConsentReview(ActionRequest { context: c.context().clone() });
        }
        assert_ne!(a.digest().unwrap(), c.digest().unwrap());
    }
}
#[test]
fn existing_key_precedes_revision_gate_and_changed_body_never_reveals_op_id() {
    let mut l = ledger();
    let c = cmd(&l, 1, "target");
    let id = l.admit(7, &c, 0, Ok(())).unwrap().id();
    assert_eq!(l.admit(7, &c, 999, Err(RejectCode::StaleTarget)), Ok(Admission::Replay(id)));
    let mut changed = c.clone();
    if let UiCommand::ProjectChoose(x) = &mut changed {
        x.context.revision = Decimal(2);
    }
    assert_eq!(l.admit(7, &changed, 999, Ok(())), Err(RejectCode::InvalidRequest));
    assert_eq!(l.key_count(), 1);
}
#[test]
fn action_bitmap_allows_out_of_order_and_consumes_rejected_numbers() {
    let mut l = ledger();
    let two = cmd(&l, 2, "two");
    let one = cmd(&l, 1, "one");
    assert!(l.admit(7, &two, 0, Ok(())).is_ok());
    assert!(l.admit(7, &one, 0, Ok(())).is_ok());
    let three = cmd(&l, 3, "three");
    assert_eq!(l.admit(7, &three, 0, Err(RejectCode::Unavailable)), Err(RejectCode::Unavailable));
    assert_eq!(l.admit(7, &three, 2000, Ok(())), Err(RejectCode::StaleTarget));
    assert!(l.admit(7, &cmd(&l, 4, "four"), 2000, Ok(())).is_ok());
    assert!(
        l.rejected_actions().iter().any(|r| r.client_action_id == three.context().client_action_id && r.not_executed)
    );
}
#[test]
fn high_water_boundaries_and_delta_64_do_not_wrap() {
    for (n, expected) in
        [(37, None), (164, None), (36, Some(RejectCode::StaleTarget)), (165, Some(RejectCode::InvalidRequest))]
    {
        let mut l = ledger();
        l.admit(7, &cmd(&l, 64, "a"), 0, Ok(())).unwrap();
        l.admit(7, &cmd(&l, 100, "b"), 0, Ok(())).unwrap();
        let result = l.admit(7, &cmd(&l, n, "c"), 0, Ok(()));
        if let Some(code) = expected {
            assert_eq!(result, Err(code));
        } else {
            assert!(result.is_ok());
        }
    }
}
#[test]
fn same_target_aliases_share_one_operation_but_every_key_is_counted() {
    let mut l = ledger();
    let a = cmd(&l, 1, "same");
    let first = l.admit(7, &a, 0, Ok(())).unwrap().id();
    let b = cmd(&l, 2, "same");
    assert_eq!(l.admit(7, &b, 0, Ok(())), Ok(Admission::Replay(first)));
    assert_eq!(l.key_count(), 2);
    assert_eq!(l.active(), 1);
    let mut changed = cmd(&l, 3, "same");
    if let UiCommand::ProjectChoose(c) = &mut changed {
        c.context.revision = Decimal(2);
    }
    assert_eq!(l.admit(7, &changed, 0, Ok(())), Err(RejectCode::Busy));
}
#[test]
fn eight_active_and_256_unacknowledged_keys_are_hard_caps() {
    let mut l = ledger();
    for n in 1..=8 {
        l.admit(7, &cmd(&l, n, &format!("t{n}")), 0, Ok(())).unwrap();
    }
    assert_eq!(l.admit(7, &cmd(&l, 9, "ninth"), 1000, Ok(())), Err(RejectCode::Capacity));
    let mut l = ledger();
    for n in 1..=256 {
        let id = l.admit(7, &cmd(&l, n, &format!("t{n}")), n * 2000, Ok(())).unwrap().id();
        terminal(&mut l, id, n);
    }
    assert_eq!(l.admit(7, &cmd(&l, 257, "full"), 600_000, Ok(())), Err(RejectCode::Capacity));
    assert_eq!(l.key_count(), 256);
    assert!(l.control_bytes() <= CONTROL_RESERVE);
    assert!(l.general_bytes() <= BYTE_LIMIT - CONTROL_RESERVE);
    assert!(l.allocated_bytes() <= BYTE_LIMIT);
}
#[test]
fn rate_bucket_refills_four_per_second_and_rolling_120_counts_capacity_attempts() {
    let mut l = ledger();
    for n in 1..=8 {
        l.admit(7, &cmd(&l, n, "alias"), 0, Ok(())).unwrap();
    }
    assert_eq!(l.admit(7, &cmd(&l, 9, "alias"), 0, Ok(())), Err(RejectCode::RateLimited));
    assert!(l.admit(7, &cmd(&l, 10, "alias"), 250, Ok(())).is_ok());
    assert_eq!(l.admit(7, &cmd(&l, 9, "alias"), 1000, Ok(())), Err(RejectCode::StaleTarget));
    let mut l = ledger();
    for n in 1..=120 {
        l.admit(7, &cmd(&l, n, "alias"), n * 250, Ok(())).unwrap();
    }
    assert_eq!(l.admit(7, &cmd(&l, 121, "alias"), 30_250, Ok(())), Err(RejectCode::RateLimited));
}
#[test]
fn event_ack_survives_snapshot_churn_and_300_operations_need_no_resnapshot() {
    let mut l = ledger();
    for n in 1..=300 {
        let id = l.admit(7, &cmd(&l, n, "target"), n * 2000, Ok(())).unwrap().id();
        let t = terminal(&mut l, id, n);
        if n == 1 {
            for sequence in 2..=90 {
                let views = l.views(sequence);
                assert_eq!(views[0].terminal.as_ref().unwrap().ack_token, t.ack_token);
            }
        }
        ack(&mut l, &t).unwrap();
        assert_eq!(l.key_count(), 0);
        assert_eq!(l.admit(7, &cmd(&l, n, "target"), n * 2000, Ok(())), Err(RejectCode::StaleTarget));
    }
}
#[test]
fn ack_is_atomic_and_unknown_queued_old_view_or_forged_proof_cannot_reclaim() {
    let mut l = ledger();
    let a = l.admit(7, &cmd(&l, 1, "a"), 0, Ok(())).unwrap().id();
    let b = l.admit(7, &cmd(&l, 2, "b"), 0, Ok(())).unwrap().id();
    let t = terminal(&mut l, a, 1);
    let bad = Acknowledgement { op_id: b, ack_token: opaque() };
    let request = AckRequest {
        view_epoch: l.epoch(),
        acknowledgements: vec![Acknowledgement { op_id: a, ack_token: t.ack_token }, bad],
    };
    assert!(l.ack(7, &request).is_err());
    assert_eq!(l.key_count(), 2);
    let old = l.epoch();
    l.attach(7).unwrap();
    assert_eq!(
        l.ack(
            7,
            &AckRequest {
                view_epoch: old,
                acknowledgements: vec![Acknowledgement { op_id: a, ack_token: t.ack_token }]
            }
        ),
        Err(RejectCode::StaleView)
    );
    let token = l.views(1).into_iter().find(|v| v.op_id == a).unwrap().terminal.unwrap();
    ack(&mut l, &token).unwrap();
    assert_eq!(l.key_count(), 1);
}
#[test]
fn only_recent_64_ack_receipts_replay_and_never_reexecute() {
    let mut l = ledger();
    let mut first = None;
    let mut last = None;
    for n in 1..=65 {
        let id = l.admit(7, &cmd(&l, n, "x"), n * 2000, Ok(())).unwrap().id();
        let t = terminal(&mut l, id, n);
        ack(&mut l, &t).unwrap();
        if n == 1 {
            first = Some(t.clone());
        }
        last = Some(t);
    }
    assert_eq!(ack(&mut l, &first.unwrap()), Err(RejectCode::StaleTarget));
    ack(&mut l, &last.unwrap()).unwrap();
    assert_eq!(l.key_count(), 0);
}
#[test]
fn native_reload_and_malformed_request_do_not_reset_ledger_or_namespace() {
    let mut l = ledger();
    let namespace = l.namespace();
    let c = cmd(&l, 1, "x");
    let id = l.admit(7, &c, 0, Ok(())).unwrap().id();
    l.attach(7).unwrap();
    let mut replay = c.clone();
    if let UiCommand::ProjectChoose(r) = &mut replay {
        r.context.view_epoch = l.epoch();
    }
    assert_eq!(l.admit(7, &replay, 1, Ok(())), Ok(Admission::Replay(id)));
    assert_eq!(l.namespace(), namespace);
    assert_eq!(l.validate_view(8, l.epoch()), Err(RejectCode::StaleView));
}
#[test]
fn projection_protects_known_secret_home_paths_and_uncertain_large_content() {
    for s in ["/Users/person/auth.json", "/home/person/file", "Bearer abc", "password=x", "key sk-abc"] {
        assert!(matches!(text(s), DisplayText::Protected));
    }
    assert!(matches!(path_label("/project/src/main.rs", "/project"), DisplayText::Text { .. }));
    assert!(matches!(path_label("/Users/person/key", "/project"), DisplayText::Protected));
    let encoded = serde_json::to_string(&text("token=synthetic")).unwrap();
    assert!(!encoded.contains("synthetic"));
}
#[test]
fn link_broker_requires_issued_handle_and_never_reconstructs_url_from_ui() {
    let mut b = links::LinkBroker::new(3);
    for s in ["file:///tmp/x", "javascript:alert(1)", "https://user:pass@example.com/", "data:text/plain,x"] {
        assert!(b.register(s).is_none());
    }
    let (h, host) = b.register("https://www.example.com/path?value=private").unwrap();
    assert_eq!(host, "www.example.com");
    assert!(b.native(h, 2).is_err());
    assert!(b.native(opaque(), 3).is_err());
    assert_eq!(b.native(h, 3).unwrap().0, "https://www.example.com/path?value=private");
    b.reset(4);
    assert!(b.native(h, 4).is_err());
}
#[test]
fn controller_rejected_response_loss_has_explicit_not_executed_evidence() {
    let mut c = Controller::new(7, 0);
    c.attach(7, AttachRequest { protocol_version: 1 }).unwrap();
    let command = UiCommand::ProjectChoose(ActionRequest {
        context: ActionContext {
            view_epoch: c.ledger.epoch(),
            client_action_id: Token::new(&format!("{}.1", c.ledger.namespace().as_str())).unwrap(),
            target_handle: Token::new("stale-target").unwrap(),
            revision: c.revision(),
        },
    });
    let (receipt, work) = c.dispatch(7, command.clone(), 0);
    assert!(matches!(receipt, OperationReceipt::Rejected { code: RejectCode::StaleTarget, .. }));
    assert!(work.is_none());
    let (receipt, _) = c.dispatch(7, command, 1000);
    assert!(matches!(receipt, OperationReceipt::Rejected { code: RejectCode::StaleTarget, .. }));
    let snapshot = c.snapshot(2).unwrap();
    assert_eq!(snapshot.rejected_actions.len(), 1);
    assert!(snapshot.rejected_actions[0].not_executed);
}
#[test]
fn controller_admission_never_waits_for_native_and_replay_schedules_no_second_work() {
    let mut c = Controller::new(7, 0);
    c.attach(7, AttachRequest { protocol_version: 1 }).unwrap();
    let command = UiCommand::ProjectChoose(ActionRequest {
        context: ActionContext {
            view_epoch: c.ledger.epoch(),
            client_action_id: Token::new(&format!("{}.1", c.ledger.namespace().as_str())).unwrap(),
            target_handle: c.window_handle(),
            revision: c.revision(),
        },
    });
    let (a, work) = c.dispatch(7, command.clone(), 0);
    assert!(work.is_some());
    let (b, again) = c.dispatch(7, command, 1000);
    assert_eq!(a, b);
    assert!(again.is_none());
    let effects = c.execute(work.unwrap(), 1000);
    assert!(matches!(effects.as_slice(), [controller::Effect::PickProject { .. }]));
}

#[test]
fn channel_receipt_is_only_in_channel_body_and_ack_batch_fits_4096() {
    let token = ReceiptToken::from_entropy([0x42; 16]);
    let mut c = Controller::new(7, 0);
    let envelope = c.attach(7, AttachRequest { protocol_version: 1 }).unwrap();
    let invoke = serde_json::to_string(&envelope).unwrap();
    assert!(!invoke.contains("receiptToken"));
    let channel = ChannelEnvelope { envelope, receipt_token: token };
    let raw = serde_json::to_string(&channel).unwrap();
    assert!(raw.contains("receiptToken"));
    assert!(!format!("{channel:?}").contains("42424242"));
    let values = (1..=32)
        .map(|n| ChannelReceipt {
            seq: Decimal(u64::MAX - n),
            receipt_token: ReceiptToken::from_entropy([n as u8; 16]),
        })
        .collect();
    let request =
        ChannelAckRequest { view_epoch: Decimal(u64::MAX), attach_generation: Decimal(u64::MAX), receipts: values };
    let encoded = serde_json::to_vec(&serde_json::json!({"request":request})).unwrap();
    assert!(encoded.len() <= 4096);
    assert!(
        decode::<ChannelAckRequest>(br#"{"viewEpoch":"1","attachGeneration":"1","receipts":[],"seq":"2"}"#).is_err()
    );
}
#[test]
fn complete_conversations_200_201_and_handle_nonreuse() {
    let mut c = Controller::new(7, 0);
    c.attach(7, AttachRequest { protocol_version: 1 }).unwrap();
    let first = c.snapshot(1).unwrap().active_conversation_handle;
    let meta = |n: u64| rf_code_state::StoredMeta {
        id: rf_code_state::ConvId(n),
        title: format!("Conversation {n}"),
        created_ms: n,
        updated_ms: n,
    };
    c.reduce(rf_code_state::Input::Restored((1..200).map(meta).collect()));
    let full = c.snapshot(2).unwrap();
    assert_eq!(full.conversations.len(), 200);
    let removed = full.conversations.iter().find(|v| v.handle != first).unwrap().handle;
    let id = c.conversation_id(removed).unwrap();
    c.reduce(rf_code_state::Input::DeleteConversation { id, now_ms: 201 });
    c.reduce(rf_code_state::Input::Restored(vec![meta(id.0)]));
    let full = c.snapshot(3).unwrap();
    assert_eq!(full.conversations.len(), 200);
    assert!(full.conversations.iter().all(|v| v.handle != removed));
    c.reduce(rf_code_state::Input::Restored(vec![meta(1000)]));
    assert!(matches!(c.snapshot(4), Err(RejectCode::Capacity)));
}
#[test]
fn terminal_token_survives_epoch_metadata_rebinding_and_recent_receipt_replays() {
    let mut l = ledger();
    let id = l.admit(7, &cmd(&l, 1, "a"), 0, Ok(())).unwrap().id();
    let original = terminal(&mut l, id, 1);
    let old = l.epoch();
    l.attach(7).unwrap();
    assert!(
        l.ack(
            7,
            &AckRequest {
                view_epoch: old,
                acknowledgements: vec![Acknowledgement { op_id: id, ack_token: original.ack_token }]
            }
        )
        .is_err()
    );
    assert!(ack(&mut l, &original).is_err(), "new epoch must first expose terminal metadata");
    let view = l.views(2).remove(0);
    let rebound = view.terminal.unwrap();
    assert_eq!(rebound.ack_token, original.ack_token);
    assert_eq!(rebound.op_id, original.op_id);
    ack(&mut l, &rebound).unwrap();
    l.attach(7).unwrap();
    ack(&mut l, &rebound).unwrap();
}
#[test]
fn safety_ids_are_closed_but_do_not_consume_general_sequence_or_ledger() {
    let mut c = Controller::new(7, 0);
    c.attach(7, AttachRequest { protocol_version: 1 }).unwrap();
    let ns = c.ledger.namespace();
    let start = c.ledger.next();
    for suffix in ["1", "safety.0", "safety.01", "safety.-1", "safety.18446744073709551616"] {
        let command = UiCommand::ConnectionDisconnect(ActionRequest {
            context: ActionContext {
                view_epoch: c.ledger.epoch(),
                client_action_id: Token::new(&format!("{}.{suffix}", ns.as_str())).unwrap(),
                target_handle: c.window_handle(),
                revision: c.revision(),
            },
        });
        assert!(matches!(
            c.dispatch(7, command, 0).0,
            OperationReceipt::Rejected { code: RejectCode::InvalidRequest, .. }
        ));
    }
    let command = UiCommand::ConnectionDisconnect(ActionRequest {
        context: ActionContext {
            view_epoch: c.ledger.epoch(),
            client_action_id: Token::new(&format!("{}.safety.1", ns.as_str())).unwrap(),
            target_handle: c.window_handle(),
            revision: c.revision(),
        },
    });
    let (a, work) = c.dispatch(7, command.clone(), 0);
    assert!(work.is_some());
    let (b, again) = c.dispatch(7, command, 0);
    assert_eq!(a, b);
    assert!(again.is_none());
    assert_eq!(c.ledger.next(), start);
    assert_eq!(c.ledger.key_count(), 0);
}
