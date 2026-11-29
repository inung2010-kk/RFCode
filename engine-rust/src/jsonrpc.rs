//! Line-delimited JSON-RPC 2.0 (RF-ENGINE-ARCH §2). Same wire contract as engine/src/protocol/jsonrpc.ts.

use serde_json::{Map, Value};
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
    Request { id: Value, method: String, params: Option<Value> },
    Notification { method: String, params: Option<Value> },
    Response,
    Invalid { id: Value, code: i64, message: &'static str },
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
    let msg: Map<String, Value> = match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(m)) => m,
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
    if !msg.contains_key("method") && (msg.contains_key("result") || msg.contains_key("error")) {
        return Incoming::Response;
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

pub fn encode_notification(method: &str, params: &Value) -> String {
    let method = Value::from(method);
    format!("{{\"jsonrpc\":\"2.0\",\"method\":{method},\"params\":{params}}}\n")
}
