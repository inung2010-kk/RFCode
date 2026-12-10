// JSON-RPC framing and parsing: same results as engine/src/protocol/jsonrpc.ts (engine/test/jsonrpc.test.ts).

use rf_engine::jsonrpc::*;
use serde_json::{json, Value};
use std::io::Cursor;

#[test]
fn read_line_splits_and_caps_unfinished_lines() {
    let mut buf = Vec::new();
    let mut r = Cursor::new(b"{\"a\":1}\n12345678\n123456789".to_vec());
    assert_eq!(read_line(&mut r, 8, &mut buf).unwrap(), ReadLine::Line(b"{\"a\":1}".to_vec()));
    assert_eq!(read_line(&mut r, 8, &mut buf).unwrap(), ReadLine::Line(b"12345678".to_vec()));
    assert_eq!(read_line(&mut r, 8, &mut buf).unwrap(), ReadLine::TooLong);
    let mut tail = Cursor::new(b"ok\npartial".to_vec());
    read_line(&mut tail, 8, &mut buf).unwrap();
    assert_eq!(read_line(&mut tail, 8, &mut buf).unwrap(), ReadLine::Eof);
}

#[test]
fn malformed_input_becomes_an_error_reply() {
    let cases: &[(&[u8], i64, Value)] = &[
        (b"{nope", PARSE_ERROR, Value::Null),
        (&[0xff, 0xfe], PARSE_ERROR, Value::Null),
        (b"", PARSE_ERROR, Value::Null),
        (b"[]", INVALID_REQUEST, Value::Null),
        (br#"{"jsonrpc":"1.0","id":1,"method":"x"}"#, INVALID_REQUEST, json!(1)),
        (br#"{"jsonrpc":"2.0","id":{},"method":"x"}"#, INVALID_REQUEST, Value::Null),
        (br#"{"jsonrpc":"2.0","id":null,"method":"x"}"#, INVALID_REQUEST, Value::Null),
        (br#"{"jsonrpc":"2.0","id":1.5,"method":"x"}"#, INVALID_REQUEST, Value::Null),
        (br#"{"jsonrpc":"2.0","id":2,"method":"x","params":3}"#, INVALID_REQUEST, json!(2)),
        (br#"{"jsonrpc":"2.0","id":3,"method":""}"#, INVALID_REQUEST, json!(3)),
    ];
    for (line, code, id) in cases {
        match parse_line(line) {
            Incoming::Invalid { id: got, code: c, .. } => assert_eq!((c, got), (*code, id.clone()), "{line:?}"),
            other => panic!("{line:?} -> {other:?}"),
        }
    }
}

#[test]
fn duplicate_object_keys_are_rejected_after_unescaping() {
    for line in [
        br#"{"jsonrpc":"2.0","id":1,"method":"session/new","params":{"cwd":"/tmp","cwd":"/tmp"}}"#.as_slice(),
        br#"{"jsonrpc":"2.0","id":"p_1","result":{"outcome":{"outcome":"cancelled"},"outcome":{"outcome":"selected"}}}"#.as_slice(),
        br#"{"jsonrpc":"2.0","id":1,"method":"m","params":{"a":1,"\u0061":2}}"#.as_slice(),
    ] {
        assert!(matches!(parse_line(line), Incoming::Invalid { .. }), "accepted {line:?}");
    }
}

#[test]
fn crlf_integral_float_ids_and_message_kinds() {
    let r = parse_line(b"{\"jsonrpc\":\"2.0\",\"id\":\"a\",\"method\":\"m\"}\r");
    assert_eq!(r, Incoming::Request { id: json!("a"), method: "m".into(), params: None });
    assert!(
        matches!(parse_line(br#"{"jsonrpc":"2.0","id":1.0,"method":"m"}"#), Incoming::Request { id, .. } if id == json!(1))
    );
    assert!(matches!(parse_line(br#"{"jsonrpc":"2.0","method":"m"}"#), Incoming::Notification { .. }));
    assert_eq!(
        parse_line(br#"{"jsonrpc":"2.0","id":5,"result":{}}"#),
        Incoming::Response { id: json!(5), result: Ok(json!({})) }
    );
    assert_eq!(
        parse_line(br#"{"jsonrpc":"2.0","id":"p_1","error":{"code":-1}}"#),
        Incoming::Response { id: json!("p_1"), result: Err(json!({"code":-1})) }
    );
    assert!(matches!(
        parse_line(br#"{"jsonrpc":"2.0","id":1,"result":{},"error":{}}"#),
        Incoming::Invalid { code: INVALID_REQUEST, .. }
    ));
    assert!(!encode_error(&json!(1), -1, "a\nb").trim_end().contains('\n'));
}
