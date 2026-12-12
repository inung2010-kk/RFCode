use rf_ui_core::dto::{RejectCode, command_byte_limit, decode};
use tauri::ipc::{InvokeBody, Request};
pub fn request<T: serde::de::DeserializeOwned>(command: &str, r: &Request<'_>) -> Result<T, RejectCode> {
    let content_type = r.headers().get("content-type").and_then(|v| v.to_str().ok());
    decode_raw(command, content_type, r.body())
}
/// Outer HTTP Content-Type of every IPC request under the isolation pattern (tauri.conf.json
/// `security.pattern.use = "isolation"`). The isolation frame wraps each payload in an AES-GCM
/// JSON envelope `{nonce, payload, contentType}` and the main frame posts that envelope with
/// `Content-Type: application/json` (tauri 2.13.0 scripts/ipc-protocol.js:29-32,
/// process-ipc-message-fn.js:42). Tauri then decrypts it and makes the body `InvokeBody::Raw` only
/// when the authenticated inner contentType is application/octet-stream (src/ipc/protocol.rs:460-522),
/// but it keeps the outer headers. BUG-G51-1: requiring octet-stream here rejected every real call.
/// A request without the isolation envelope (octet-stream outer header) is still refused: fail closed.
pub const ISOLATION_ENVELOPE_CONTENT_TYPE: &str = "application/json";
pub fn decode_raw<T: serde::de::DeserializeOwned>(
    command: &str,
    content_type: Option<&str>,
    body: &InvokeBody,
) -> Result<T, RejectCode> {
    let limit = command_byte_limit(command).ok_or(RejectCode::InvalidRequest)?;
    if content_type != Some(ISOLATION_ENVELOPE_CONTENT_TYPE) {
        return Err(RejectCode::InvalidRequest);
    }
    let InvokeBody::Raw(bytes) = body else { return Err(RejectCode::InvalidRequest) };
    if bytes.len() > limit {
        return Err(RejectCode::InvalidRequest);
    }
    decode(bytes)
}
pub fn channel_id(s: &str) -> Result<u32, RejectCode> {
    let s = s.strip_prefix("__CHANNEL__:").ok_or(RejectCode::InvalidRequest)?;
    let n = s.parse::<u32>().map_err(|_| RejectCode::InvalidRequest)?;
    if n.to_string() != s {
        return Err(RejectCode::InvalidRequest);
    }
    Ok(n)
}
#[cfg(test)]
mod tests {
    use super::*;
    use rf_ui_core::dto::AttachRequest;
    #[test]
    fn raw_only_and_strict_envelope() {
        let ok = br#"{"protocolVersion":1}"#.to_vec();
        assert!(
            decode_raw::<AttachRequest>(
                "rf_ui_attach",
                Some(ISOLATION_ENVELOPE_CONTENT_TYPE),
                &InvokeBody::Raw(ok.clone())
            )
            .is_ok()
        );
        for body in [
            InvokeBody::Json(serde_json::Value::Null),
            InvokeBody::Json(serde_json::json!([1, 2, 3])),
            InvokeBody::Json(serde_json::json!({"protocolVersion":1})),
        ] {
            assert!(decode_raw::<AttachRequest>("rf_ui_attach", Some(ISOLATION_ENVELOPE_CONTENT_TYPE), &body).is_err());
        }
        // BUG-G51-1: octet-stream is the inner (decrypted) type, never the outer header of a real call.
        for ct in [None, Some("application/octet-stream"), Some("text/plain"), Some("application/json; charset=utf-8")]
        {
            assert!(decode_raw::<AttachRequest>("rf_ui_attach", ct, &InvokeBody::Raw(ok.clone())).is_err());
        }
        for b in [
            br#"{"protocolVersion":1,"protocolVersion":1}"#.to_vec(),
            vec![255],
            br#"{"protocolVersion":1,"extra":true}"#.to_vec(),
        ] {
            assert!(
                decode_raw::<AttachRequest>("rf_ui_attach", Some(ISOLATION_ENVELOPE_CONTENT_TYPE), &InvokeBody::Raw(b))
                    .is_err()
            );
        }
    }
    #[test]
    fn exact_byte_limits_and_channel_numbers() {
        for cmd in rf_ui_core::dto::COMMANDS {
            let limit = command_byte_limit(cmd).unwrap();
            let mut bytes = b"{}".to_vec();
            bytes.resize(limit, b' ');
            assert!(
                decode_raw::<serde_json::Value>(
                    cmd,
                    Some(ISOLATION_ENVELOPE_CONTENT_TYPE),
                    &InvokeBody::Raw(bytes.clone())
                )
                .is_ok()
            );
            bytes.push(b' ');
            assert!(
                decode_raw::<serde_json::Value>(cmd, Some(ISOLATION_ENVELOPE_CONTENT_TYPE), &InvokeBody::Raw(bytes))
                    .is_err()
            );
        }
        for s in ["__CHANNEL__:0", "__CHANNEL__:4294967295"] {
            assert!(channel_id(s).is_ok());
        }
        for s in ["__CHANNEL__:01", "__CHANNEL__:+1", "__CHANNEL__:4294967296", "0"] {
            assert!(channel_id(s).is_err());
        }
    }
}
