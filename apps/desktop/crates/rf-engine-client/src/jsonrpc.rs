//! JSON-RPC 2.0 envelopes on one line. `params` is kept as the original raw JSON text, which is
//! what the approval contract requires (options/target/hash are never rebuilt by the client).

use std::borrow::Cow;

use rf_code_state::{
    ApprovalRequest, ConnectionState, ConnectionStatus, OptionKind, PermissionOption, RequestId, StopReason,
};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireId {
    Int(i64),
    Str(String),
}

impl WireId {
    fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Number(number) => number.as_i64().map(Self::Int),
            Value::String(text) => Some(Self::Str(text.clone())),
            _ => None,
        }
    }

    pub fn to_request_id(&self) -> RequestId {
        match self {
            Self::Int(id) => RequestId::Int(*id),
            Self::Str(id) => RequestId::Str(id.clone()),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::Int(id) => json!(id),
            Self::Str(id) => json!(id),
        }
    }
}

#[derive(Debug)]
pub enum Incoming {
    Response {
        id: WireId,
        result: Value,
    },
    /// `data_code` is `error.data.code` when it is a string (G4-B workspace codes).
    Error {
        id: Option<WireId>,
        code: i64,
        message: String,
        data_code: Option<String>,
    },
    Notification {
        method: String,
        params: Option<String>,
    },
    Request {
        id: WireId,
        method: String,
        params: Option<String>,
    },
}

#[derive(Debug)]
pub struct JsonRpcError;

#[derive(Deserialize)]
struct Envelope<'a> {
    // Cow keeps the zero-copy borrow for ordinary strings while accepting every legal RFC 8259
    // escape (`\/`, `\uXXXX`), which must not be treated as a protocol violation (G1-M2).
    #[serde(borrow)]
    jsonrpc: Option<Cow<'a, str>>,
    #[serde(borrow)]
    id: Option<&'a RawValue>,
    #[serde(borrow)]
    method: Option<Cow<'a, str>>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
    #[serde(borrow)]
    result: Option<&'a RawValue>,
    error: Option<ErrorBody>,
}

#[derive(Deserialize)]
struct ErrorBody {
    code: i64,
    message: Option<String>,
    data: Option<Value>,
}

fn parse_id(raw: &RawValue) -> Result<WireId, JsonRpcError> {
    let value: Value = serde_json::from_str(raw.get()).map_err(|_| JsonRpcError)?;
    WireId::from_value(&value).ok_or(JsonRpcError)
}

pub fn parse(line: &[u8]) -> Result<Incoming, JsonRpcError> {
    let text = std::str::from_utf8(line).map_err(|_| JsonRpcError)?;
    let envelope: Envelope<'_> = serde_json::from_str(text).map_err(|_| JsonRpcError)?;
    if envelope.jsonrpc.as_deref() != Some("2.0") {
        return Err(JsonRpcError);
    }
    let id = envelope.id.map(parse_id).transpose()?;
    let params = envelope.params.map(|raw| raw.get().to_owned());
    if let Some(method) = envelope.method {
        let method = method.into_owned();
        return match id {
            Some(id) => Ok(Incoming::Request { id, method, params }),
            None => Ok(Incoming::Notification { method, params }),
        };
    }
    if let Some(result) = envelope.result {
        let id = id.ok_or(JsonRpcError)?;
        let result: Value = serde_json::from_str(result.get()).map_err(|_| JsonRpcError)?;
        return Ok(Incoming::Response { id, result });
    }
    if let Some(error) = envelope.error {
        let data_code =
            error.data.as_ref().and_then(|data| data.get("code")).and_then(Value::as_str).map(str::to_owned);
        return Ok(Incoming::Error { id, code: error.code, message: error.message.unwrap_or_default(), data_code });
    }
    Err(JsonRpcError)
}

fn line(value: Value) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub fn request(id: u64, method: &str, params: Value) -> Result<Vec<u8>, serde_json::Error> {
    line(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
}

pub fn notification(method: &str, params: Value) -> Result<Vec<u8>, serde_json::Error> {
    line(json!({"jsonrpc": "2.0", "method": method, "params": params}))
}

pub fn permission_result(
    id: &RequestId,
    outcome: &rf_code_state::PermissionOutcome,
) -> Result<Vec<u8>, serde_json::Error> {
    let outcome = match outcome {
        rf_code_state::PermissionOutcome::Selected { option_id } => {
            json!({"outcome": {"outcome": "selected", "optionId": option_id}})
        }
        rf_code_state::PermissionOutcome::Cancelled => json!({"outcome": {"outcome": "cancelled"}}),
    };
    line(json!({"jsonrpc": "2.0", "id": request_id_value(id), "result": outcome}))
}

pub fn method_not_found(id: &WireId) -> Result<Vec<u8>, serde_json::Error> {
    line(json!({"jsonrpc": "2.0", "id": id.to_value(), "error": {"code": -32601, "message": "Method not found"}}))
}

pub fn request_id_value(id: &RequestId) -> Value {
    match id {
        RequestId::Int(id) => json!(id),
        RequestId::Str(id) => json!(id),
    }
}

pub fn stop_reason(value: &str) -> StopReason {
    match value {
        "end_turn" => StopReason::EndTurn,
        "cancelled" => StopReason::Cancelled,
        "max_tokens" => StopReason::MaxTokens,
        "refusal" => StopReason::Refusal,
        other => StopReason::Other(other.to_owned()),
    }
}

/// ACP `toolCall.locations` is a JSON array; index 0 is the primary target. A plain
/// `Value::get("0")` lookup would only find an object key and always miss the array element
/// (G1-M3).
fn first_location_path(tool: &Value) -> Option<&str> {
    tool.get("locations")?.as_array()?.first()?.get("path")?.as_str()
}

/// `session/update` with `agent_message_chunk` text. Other update kinds are not UI text yet.
pub fn chunk_from_params(params: Option<&str>) -> Option<(String, String)> {
    let value: Value = serde_json::from_str(params?).ok()?;
    let session_id = value.get("sessionId")?.as_str()?.to_owned();
    let update = value.get("update")?;
    if update.get("sessionUpdate")?.as_str()? != "agent_message_chunk" {
        return None;
    }
    let text = update.get("content")?.get("text")?.as_str()?.to_owned();
    Some((session_id, text))
}

pub fn status_from_params(params: Option<&str>) -> Option<ConnectionStatus> {
    let value: Value = serde_json::from_str(params?).ok()?;
    let seq = value.get("seq")?.as_u64()?;
    let state = match value.get("state")?.as_str()? {
        "none" => ConnectionState::None,
        "ready" => ConnectionState::Ready,
        "error" => ConnectionState::Error,
        _ => return None,
    };
    Some(ConnectionStatus {
        seq,
        kind: value.get("kind").and_then(Value::as_str).map(str::to_owned),
        state,
        code: value.get("code").and_then(Value::as_str).map(str::to_owned),
        model: value.get("model").and_then(Value::as_str).map(str::to_owned),
        key_hint: value.get("keyHint").and_then(Value::as_str).map(str::to_owned),
    })
}

/// Keep the engine's params text untouched. The display fields are only best-effort reads of
/// fields the engine already sent; the state stores `raw_params` and never rebuilds them.
pub fn approval_from_params(request_id: RequestId, raw_params: String) -> ApprovalRequest {
    let value: Value = serde_json::from_str(&raw_params).unwrap_or(Value::Null);
    let tool = value.get("toolCall").filter(|v| v.is_object());
    let session_id = value.get("sessionId").and_then(Value::as_str).unwrap_or_default().to_owned();
    let tool_call_id = value
        .get("toolCallId")
        .and_then(Value::as_str)
        .or_else(|| tool.and_then(|v| v.get("toolCallId")).and_then(Value::as_str))
        .map(str::to_owned);
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .or_else(|| tool.and_then(|v| v.get("title")).and_then(Value::as_str))
        .map(str::to_owned);
    let target = value
        .get("target")
        .and_then(Value::as_str)
        .or_else(|| tool.and_then(|v| v.get("target")).and_then(Value::as_str))
        .or_else(|| tool.and_then(first_location_path))
        .map(str::to_owned);
    let content_hash = value
        .get("contentHash")
        .and_then(Value::as_str)
        .or_else(|| value.get("content_hash").and_then(Value::as_str))
        .or_else(|| tool.and_then(|v| v.get("contentHash")).and_then(Value::as_str))
        .or_else(|| tool.and_then(|v| v.get("content_hash")).and_then(Value::as_str))
        .map(str::to_owned);
    let options = value
        .get("options")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|option| {
                    let option_id = option.get("optionId")?.as_str()?.to_owned();
                    let name = option.get("name").and_then(Value::as_str).unwrap_or(&option_id).to_owned();
                    let kind = option.get("kind").and_then(Value::as_str).unwrap_or_default();
                    Some(PermissionOption { option_id, name, kind: OptionKind::from_wire(kind) })
                })
                .collect()
        })
        .unwrap_or_default();
    ApprovalRequest { request_id, session_id, tool_call_id, title, target, content_hash, options, raw_params }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_envelope_kind() {
        let response = parse(br#"{"jsonrpc":"2.0","id":3,"result":{"a":1}}"#).unwrap();
        assert!(matches!(response, Incoming::Response { id: WireId::Int(3), .. }));
        let error = parse(br#"{"jsonrpc":"2.0","id":"x","error":{"code":-32602,"message":"bad"}}"#).unwrap();
        assert!(matches!(error, Incoming::Error { id: Some(WireId::Str(_)), code: -32602, data_code: None, .. }));
        let error = parse(
            br#"{"jsonrpc":"2.0","id":4,"error":{"code":-32602,"message":"Invalid params","data":{"code":"workspace_changed"}}}"#,
        )
        .unwrap();
        assert!(
            matches!(error, Incoming::Error { data_code: Some(ref c), .. } if c == "workspace_changed"),
            "{error:?}"
        );
        let note = parse(br#"{"jsonrpc":"2.0","method":"session/update","params":{"x":1}}"#).unwrap();
        assert!(matches!(note, Incoming::Notification { .. }));
        let request =
            parse(br#"{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":[]}"#).unwrap();
        assert!(matches!(request, Incoming::Request { id: WireId::Str(_), .. }));
    }

    #[test]
    fn rejects_bad_envelopes() {
        for line in [
            br#"not json"#.as_slice(),
            br#"[1]"#.as_slice(),
            br#"{"id":1,"result":1}"#.as_slice(),
            br#"{"jsonrpc":"1.0","id":1,"result":1}"#.as_slice(),
            br#"{"jsonrpc":"2.0","id":1}"#.as_slice(),
            br#"{"jsonrpc":"2.0","id":true,"method":"m"}"#.as_slice(),
            br#"{"jsonrpc":"2.0","id":1.5,"method":"m"}"#.as_slice(),
        ] {
            assert!(parse(line).is_err(), "accepted {line:?}");
        }
    }

    #[test]
    fn approval_keeps_raw_params_and_engine_values() {
        let raw = r#"{ "sessionId":"s" , "toolCall":{"toolCallId":"call-7","title":"Write  file ✓","target":"/tmp/공백 있는/../a.txt","contentHash":"sha256:00FFab","other":1.50}, "options":[{"optionId":"allow-1","name":"Allow once","kind":"allow_once"},{"optionId":"no","kind":"reject_once"}] }"#;
        let approval = approval_from_params(RequestId::Int(5), raw.to_owned());
        assert_eq!(approval.raw_params, raw);
        assert_eq!(approval.tool_call_id.as_deref(), Some("call-7"));
        assert_eq!(approval.target.as_deref(), Some("/tmp/공백 있는/../a.txt"));
        assert_eq!(approval.content_hash.as_deref(), Some("sha256:00FFab"));
        assert_eq!(approval.options[0].option_id, "allow-1");
        assert_eq!(approval.options[0].kind, OptionKind::AllowOnce);
        assert_eq!(approval.options[1].kind, OptionKind::RejectOnce);
    }

    #[test]
    fn accepts_escaped_slash_and_reads_locations_array_target() {
        let note = parse(br#"{"jsonrpc":"2.0","method":"session\/update","params":{}}"#).unwrap();
        match note {
            Incoming::Notification { method, .. } => assert_eq!(method, "session/update"),
            other => panic!("expected notification, got {other:?}"),
        }
        let raw = r#"{"sessionId":"s","toolCall":{"locations":[{"path":"/tmp/target.rs"}]},"options":[]}"#;
        let approval = approval_from_params(RequestId::Int(1), raw.to_owned());
        assert_eq!(approval.target.as_deref(), Some("/tmp/target.rs"));
        assert_eq!(approval.raw_params, raw);
    }

    #[test]
    fn parses_status_and_chunk() {
        let status =
            status_from_params(Some(r#"{"seq":3,"kind":"byok","state":"ready","model":"m","keyHint":"0005"}"#))
                .unwrap();
        assert_eq!(status.seq, 3);
        assert_eq!(status.state, ConnectionState::Ready);
        assert_eq!(status.key_hint.as_deref(), Some("0005"));
        let chunk = chunk_from_params(Some(r#"{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"안녕"}}}"#)).unwrap();
        assert_eq!(chunk, ("s".to_owned(), "안녕".to_owned()));
        assert!(chunk_from_params(Some(r#"{"sessionId":"s","update":{"sessionUpdate":"tool_call"}}"#)).is_none());
    }
}
