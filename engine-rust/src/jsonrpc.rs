//! Line-delimited JSON-RPC 2.0 (RF-ENGINE-ARCH §2). Same wire contract as engine/src/protocol/jsonrpc.ts.

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::{Map, Number, Value};
use std::fmt;
use std::io::{self, BufRead};

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
/// Server-defined range: a request other than initialize arrived first.
pub const NOT_INITIALIZED: i64 = -32002;
/// Server-defined range: every in-flight slot is taken; the request is refused, not queued (ADR-0001 T1).
pub const SERVER_BUSY: i64 = -32001;
/// Server-defined range: the connection control is unavailable (G4-C1).
pub const CONNECTION_UNAVAILABLE: i64 = -32004;
/// Server-defined range: the process already holds the maximum number of sessions (G4-A).
pub const SESSION_LIMIT: i64 = -32003;

/// Longest line accepted, in bytes, excluding "\n". Same cap as the Swift side (§2.5, GUARD LOW-3).
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub enum ReadLine {
    Line(Vec<u8>),
    Eof,
    TooLong,
}

/// One step of line splitting, shared by the blocking and the async reader.
#[derive(Debug, PartialEq)]
pub enum Scan {
    /// No "\n" yet: consume this many bytes and read more.
    More(usize),
    /// The line in `line` is complete: consume this many bytes (the "\n" included).
    Done(usize),
    TooLong,
}

/// Moves `buf` up to the first "\n" into `line`. The unfinished part is held under the same cap as a
/// whole line, so a peer that never sends "\n" cannot grow memory past it.
pub fn scan(buf: &[u8], max: usize, line: &mut Vec<u8>) -> Scan {
    let (take, done) = match buf.iter().position(|&b| b == b'\n') {
        Some(i) => (i, true),
        None => (buf.len(), false),
    };
    if line.len() + take > max {
        return Scan::TooLong;
    }
    line.extend_from_slice(&buf[..take]);
    if done {
        Scan::Done(take + 1)
    } else {
        Scan::More(take)
    }
}

/// Reads one line. Bytes after the last "\n" at EOF are dropped.
pub fn read_line<R: BufRead>(r: &mut R, max: usize, line: &mut Vec<u8>) -> io::Result<ReadLine> {
    line.clear();
    loop {
        let buf = match r.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if buf.is_empty() {
            return Ok(ReadLine::Eof);
        }
        match scan(buf, max, line) {
            Scan::More(n) => r.consume(n),
            Scan::Done(n) => {
                r.consume(n);
                return Ok(ReadLine::Line(std::mem::take(line)));
            }
            Scan::TooLong => return Ok(ReadLine::TooLong),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Incoming {
    Request {
        id: Value,
        method: String,
        params: Option<Value>,
    },
    Notification {
        method: String,
        params: Option<Value>,
    },
    /// A response to an engine request. `id` and the single `result`/`error` are preserved for the
    /// permission pending table (G2-E); the old parser dropped both.
    Response {
        id: Value,
        result: Result<Value, Value>,
    },
    Invalid {
        id: Value,
        code: i64,
        message: &'static str,
    },
}

/// A JSON value that refuses duplicate object keys after unescaping. `serde_json::Value` silently
/// keeps the last duplicate, which would let a permission result carry two `outcome` fields.
struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(StrictVisitor)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Strict;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value without duplicate object keys")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
        Ok(Strict(Value::Bool(v)))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(Strict(Value::Number(Number::from(v))))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(Strict(Value::Number(Number::from(v))))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Number::from_f64(v).map(|n| Strict(Value::Number(n))).ok_or_else(|| E::custom("invalid number"))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(Strict(Value::String(v.to_owned())))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(Strict(Value::String(v)))
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(Strict(Value::Null))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(Strict(Value::Null))
    }

    fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        Strict::deserialize(d)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::new();
        while let Some(item) = seq.next_element::<Strict>()? {
            out.push(item.0);
        }
        Ok(Strict(Value::Array(out)))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut out = Map::new();
        while let Some((key, value)) = map.next_entry::<String, Strict>()? {
            if out.contains_key(&key) {
                return Err(de::Error::custom("duplicate object key"));
            }
            out.insert(key, value.0);
        }
        Ok(Strict(Value::Object(out)))
    }
}

/// Parse one JSON value for the synthetic tool args with the same duplicate-key refusal as
/// `parse_line` (G2E-M2, ARCH §3.1). The string length cap is checked by the caller.
#[cfg(any(test, feature = "test-provider"))]
pub(crate) fn parse_strict_value(text: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str::<Strict>(text).map(|Strict(value)| value)
}

/// Ids are strings or integers. An integral float (JSON `1.0`) counts, as in the Bun engine, and is echoed as an integer.
fn as_id(v: &Value) -> Option<Value> {
    match v {
        Value::String(_) => Some(v.clone()),
        Value::Number(n) if n.is_i64() || n.is_u64() => Some(v.clone()),
        Value::Number(n) => n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9.0e15).map(|f| Value::from(f as i64)),
        _ => None,
    }
}

/// Parses one line. Never panics; anything malformed comes back as `Invalid`.
pub fn parse_line(bytes: &[u8]) -> Incoming {
    let invalid = |id: Value, code, message| Incoming::Invalid { id, code, message };
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return invalid(Value::Null, PARSE_ERROR, "Parse error");
    };
    let msg: Map<String, Value> = match serde_json::from_str::<Strict>(text) {
        Ok(Strict(Value::Object(m))) => m,
        // Batches are not part of ACP; refuse them rather than half-support them.
        Ok(_) => return invalid(Value::Null, INVALID_REQUEST, "Invalid Request"),
        Err(_) => return invalid(Value::Null, PARSE_ERROR, "Parse error"),
    };
    let id = match msg.get("id") {
        None => None,
        Some(v) => match as_id(v) {
            Some(id) => Some(id),
            None => return invalid(Value::Null, INVALID_REQUEST, "Invalid Request"),
        },
    };
    let echo = id.clone().unwrap_or(Value::Null);
    if msg.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return invalid(echo, INVALID_REQUEST, "Invalid Request");
    }
    if !msg.contains_key("method") {
        let has_result = msg.contains_key("result");
        let has_error = msg.contains_key("error");
        if has_result || has_error {
            if has_result == has_error || msg.contains_key("params") {
                return invalid(echo, INVALID_REQUEST, "Invalid Request");
            }
            let Some(id) = id else {
                return invalid(Value::Null, INVALID_REQUEST, "Invalid Request");
            };
            let result = if has_result { Ok(msg["result"].clone()) } else { Err(msg["error"].clone()) };
            return Incoming::Response { id, result };
        }
    }
    let method = match msg.get("method").and_then(Value::as_str) {
        Some(m) if !m.is_empty() => m.to_owned(),
        _ => return invalid(echo, INVALID_REQUEST, "Invalid Request"),
    };
    let params = msg.get("params").cloned();
    if matches!(params, Some(ref p) if !(p.is_object() || p.is_array())) {
        return invalid(echo, INVALID_REQUEST, "Invalid Request");
    }
    match id {
        None => Incoming::Notification { method, params },
        Some(id) => Incoming::Request { id, method, params },
    }
}

/// serde_json escapes control characters, so each message stays on one line.
pub fn encode_result<T: serde::Serialize>(id: &Value, result: &T) -> String {
    let result = serde_json::to_string(result).unwrap_or_else(|_| "null".into());
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{result}}}\n")
}

pub fn encode_error(id: &Value, code: i64, message: &str) -> String {
    let message = Value::from(message);
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":{code},\"message\":{message}}}}}\n")
}

/// A handler error with a stable app-level `data.code` (G4-A session_limit/session_not_found).
pub fn encode_error_with_data(id: &Value, code: i64, message: &str, data_code: Option<&str>) -> String {
    let Some(data_code) = data_code else {
        return encode_error(id, code, message);
    };
    let message = Value::from(message);
    let data_code = Value::from(data_code);
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":{code},\"message\":{message},\"data\":{{\"code\":{data_code}}}}}}}\n"
    )
}

pub fn encode_notification(method: &str, params: &Value) -> String {
    let method = Value::from(method);
    format!("{{\"jsonrpc\":\"2.0\",\"method\":{method},\"params\":{params}}}\n")
}

/// An engine-to-app request. The id is always a string for permission requests (`p_<n>`).
pub fn encode_request(id: &Value, method: &str, params: &Value) -> String {
    let method = Value::from(method);
    let params = serde_json::to_string(params).unwrap_or_else(|_| "null".into());
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":{method},\"params\":{params}}}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strict_values_refuse_duplicate_keys_after_unescaping() {
        assert_eq!(parse_strict_value(r#"{"a":1,"b":[true,null]}"#).unwrap()["a"], 1);
        assert!(parse_strict_value(r#"{"a":1,"a":2}"#).is_err());
        assert!(parse_strict_value(r#"{"a":1,"\u0061":2}"#).is_err());
        assert!(parse_strict_value("[1,2]").is_ok());
    }

    #[test]
    fn error_data_codes_are_stable() {
        let text = encode_error_with_data(&json!(7), SESSION_LIMIT, "Session limit reached", Some("session_limit"));
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["error"]["code"], -32003);
        assert_eq!(value["error"]["message"], "Session limit reached");
        assert_eq!(value["error"]["data"]["code"], "session_limit");
        let plain = encode_error_with_data(&json!(7), INVALID_PARAMS, "Invalid params", None);
        let value: Value = serde_json::from_str(&plain).unwrap();
        assert!(value["error"].get("data").is_none());
    }
}
