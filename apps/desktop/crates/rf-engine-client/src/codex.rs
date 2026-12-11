//! G4-C2 Codex wire (amendment r8.3, contract v8.3, pinned Codex CLI 0.177.1 app-server v2).
//!
//! The engine passes Codex's own server requests and notifications through in two envelopes:
//! - request `_rf/codex/serverRequest {sessionId, rootThreadId, method, params}`; the app answers
//!   that JSON-RPC id with the pinned response body as `result`, or a JSON-RPC error for a request
//!   RF Code does not support;
//! - notification `_rf/codex/notification {sessionId, rootThreadId, method, params}`.
//!
//! The envelope is read strictly (duplicate keys, unknown keys or a bad id string end the run as
//! a protocol violation). The inner `params` are Codex's, read field by field: a known request
//! whose params cannot be read becomes an unsupported question (shown and refused); a known
//! notification that cannot be read, or an unknown one, is shown as an error. Nothing is guessed
//! and nothing is allowed by default.
//!
//! Consent: `_rf/codex/consent/get {}` and `_rf/codex/consent/set {tuple, accepted}` both answer
//! `{tuple, accepted}` (strict).

use rf_code_state::{
    CodexAsk, CodexEvent, CodexEventKind, CodexItem, CodexItemKind, CodexRequest, CodexResponse, CommandAsk,
    CommandDecision, CommandKind, ConsentTuple, ExecAmendment, FileAsk, FileDecision, McpAction, McpAsk, McpMeta,
    McpMode, NetworkAmendment, PermissionsAsk, ReplyBody, RequestId, Unsupported, clip, url_host,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::connection::unique_keys;

pub(crate) const SERVER_REQUEST: &str = "_rf/codex/serverRequest";
pub(crate) const NOTIFICATION: &str = "_rf/codex/notification";
pub(crate) const CONSENT_GET: &str = "_rf/codex/consent/get";
pub(crate) const CONSENT_SET: &str = "_rf/codex/consent/set";

/// Longest id or method the envelope may carry.
const ID_MAX: usize = 256;

/// The pinned server requests (`server_request_definitions!`).
const REQUESTS: [&str; 8] = [
    "item/commandExecution/requestApproval",
    "item/fileChange/requestApproval",
    "item/tool/requestUserInput",
    "mcpServer/elicitation/request",
    "item/permissions/requestApproval",
    "item/tool/call",
    "account/chatgptAuthTokens/refresh",
    "attestation/generate",
];

/// The pinned server notifications (`server_notification_definitions!`, wire names). Any of them
/// is activity of its thread; an unlisted method is shown as an error.
const NOTIFICATIONS: [&str; 90] = [
    "error",
    "thread/started",
    "thread/status/changed",
    "thread/readState/changed",
    "thread/archived",
    "thread/deleted",
    "thread/unarchived",
    "thread/closed",
    "thread/reverted",
    "skills/changed",
    "thread/name/updated",
    "thread/section/changed",
    "thread/attachment/updated",
    "thread/goal/updated",
    "thread/prediction/updated",
    "thread/goal/cleared",
    "thread/queue/changed",
    "project/changed",
    "thread/project/updated",
    "thread/environment/connected",
    "thread/environment/disconnected",
    "thread/settings/updated",
    "thread/tokenUsage/updated",
    "thread/sample/textDelta",
    "turn/started",
    "hook/started",
    "turn/completed",
    "hook/completed",
    "turn/diff/updated",
    "turn/plan/updated",
    "item/started",
    "item/autoApprovalReview/started",
    "item/autoApprovalReview/completed",
    "autoApprovalReview/strictReviewRequired",
    "item/completed",
    "rawResponseItem/completed",
    "rawResponse/completed",
    "item/agentMessage/delta",
    "item/plan/delta",
    "command/exec/outputDelta",
    "process/outputDelta",
    "thread/search/partial",
    "process/exited",
    "item/commandExecution/outputDelta",
    "item/commandExecution/terminalInteraction",
    "item/fileChange/outputDelta",
    "item/fileChange/patchUpdated",
    "serverRequest/resolved",
    "item/mcpToolCall/progress",
    "mcpServer/oauthLogin/completed",
    "mcpServer/startupStatus/updated",
    "mcpServer/event/stream/notification",
    "account/updated",
    "account/gatewayOAuth/changed",
    "account/rateLimits/updated",
    "app/list/updated",
    "remoteControl/status/changed",
    "externalAgentConfig/import/progress",
    "externalAgentConfig/import/completed",
    "fs/changed",
    "item/reasoning/summaryTextDelta",
    "item/reasoning/summaryPartAdded",
    "item/reasoning/textDelta",
    "thread/compacted",
    "model/rerouted",
    "model/verification",
    "modelProvider/authRecoveryStarted",
    "modelProvider/authRecoveryCompleted",
    "turn/moderationMetadata",
    "model/safetyBuffering/updated",
    "warning",
    "guardianWarning",
    "deprecationNotice",
    "configWarning",
    "fuzzyFileSearch/sessionUpdated",
    "fuzzyFileSearch/sessionCompleted",
    "thread/realtime/started",
    "thread/realtime/itemAdded",
    "thread/realtime/item/started",
    "thread/realtime/item/transcript/delta",
    "thread/realtime/item/completed",
    "thread/realtime/transcript/delta",
    "thread/realtime/transcript/done",
    "thread/realtime/outputAudio/delta",
    "thread/realtime/sdp",
    "thread/realtime/error",
    "thread/realtime/closed",
    "windows/worldWritableWarning",
    "windowsSandbox/setupCompleted",
    "account/login/completed",
];

// ── envelope ────────────────────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Envelope {
    session_id: String,
    root_thread_id: String,
    method: String,
    params: Value,
}

fn id_text(text: &str) -> bool {
    !text.is_empty() && text.len() <= ID_MAX && !text.chars().any(char::is_control)
}

fn envelope(params: Option<&str>) -> Option<Envelope> {
    let text = params?;
    if !unique_keys(text) {
        return None;
    }
    let envelope: Envelope = serde_json::from_str(text).ok()?;
    let ok = id_text(&envelope.session_id) && id_text(&envelope.root_thread_id) && id_text(&envelope.method);
    ok.then_some(envelope)
}

/// `_rf/codex/serverRequest`. `None`: the envelope itself is malformed (protocol violation).
pub(crate) fn server_request(request_id: RequestId, params: Option<&str>) -> Option<CodexEvent> {
    let Envelope { session_id, root_thread_id, method, params } = envelope(params)?;
    let p = params.as_object();
    let text = |key: &str| p.and_then(|p| p.get(key)).and_then(Value::as_str).map(str::to_owned);
    let ask = ask_of(&method, &params);
    let request = CodexRequest {
        request_id,
        session_id: session_id.clone(),
        thread_id: text("threadId"),
        turn_id: text("turnId"),
        item_id: text("itemId"),
        method,
        ask,
    };
    Some(CodexEvent { session_id, root_thread_id, kind: CodexEventKind::Request(Box::new(request)) })
}

/// `_rf/codex/notification`. `None`: the envelope itself is malformed (protocol violation).
pub(crate) fn notification(params: Option<&str>) -> Option<CodexEvent> {
    let Envelope { session_id, root_thread_id, method, params } = envelope(params)?;
    let thread_id = params.get("threadId").and_then(Value::as_str).map(str::to_owned);
    let kind = if NOTIFICATIONS.contains(&method.as_str()) {
        known_notification(&method, &params).unwrap_or(CodexEventKind::Unreadable { method: method.clone(), thread_id })
    } else {
        CodexEventKind::Unreadable { method, thread_id }
    };
    Some(CodexEvent { session_id, root_thread_id, kind })
}

// ── questions ───────────────────────────────────────────────────────────────────────────────

fn unsupported(what: impl Into<String>, refusal: CodexResponse) -> CodexAsk {
    CodexAsk::Unsupported(Unsupported { what: what.into(), refusal })
}

fn ask_of(method: &str, params: &Value) -> CodexAsk {
    let read = match method {
        "item/commandExecution/requestApproval" => command_ask(params).map(CodexAsk::Command),
        "item/fileChange/requestApproval" => file_ask(params).map(CodexAsk::File),
        "item/permissions/requestApproval" => permissions_ask(params).map(CodexAsk::Permissions),
        "mcpServer/elicitation/request" => return mcp_ask(params),
        "item/tool/requestUserInput" => return unsupported("a question for you", CodexResponse::Unsupported),
        _ if REQUESTS.contains(&method) => return unsupported(method, CodexResponse::Unsupported),
        _ => return unsupported(format!("unknown request {method}"), CodexResponse::Unsupported),
    };
    read.unwrap_or_else(|| unsupported(format!("unreadable {method}"), CodexResponse::Unsupported))
}

fn obj(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

/// A key that may be absent or `null`; any other type is unreadable (`Err`).
fn opt_str(map: &Map<String, Value>, key: &str) -> Result<Option<String>, ()> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(()),
    }
}

fn req_str(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key)?.as_str().map(str::to_owned)
}

/// Every request names its thread, turn and item as strings.
fn ids_ok(map: &Map<String, Value>) -> bool {
    ["threadId", "turnId", "itemId"].iter().all(|key| map.get(*key).is_some_and(Value::is_string))
}

fn exec_amendment(value: &Value) -> Option<ExecAmendment> {
    let argv = value.as_array()?;
    let words: Option<Vec<&str>> = argv.iter().map(Value::as_str).collect();
    let words = words?;
    if words.is_empty() {
        return None;
    }
    Some(ExecAmendment { raw: value.to_string(), prefix: words.join(" ") })
}

fn network_amendment(value: &Value) -> Option<NetworkAmendment> {
    let map = obj(value)?;
    let host = req_str(map, "host")?;
    let allow = match map.get("action")?.as_str()? {
        "allow" => true,
        "deny" => false,
        _ => return None,
    };
    if map.len() != 2 {
        return None;
    }
    Some(NetworkAmendment { raw: value.to_string(), host, allow })
}

fn command_decision(value: &Value) -> Option<CommandDecision> {
    match value {
        Value::String(text) => match text.as_str() {
            "accept" => Some(CommandDecision::Accept),
            "acceptForSession" => Some(CommandDecision::AcceptForSession),
            "decline" => Some(CommandDecision::Decline),
            "cancel" => Some(CommandDecision::Cancel),
            _ => None,
        },
        Value::Object(map) if map.len() == 1 => {
            let (key, inner) = map.iter().next()?;
            let inner = obj(inner)?;
            if inner.len() != 1 {
                return None;
            }
            match key.as_str() {
                "acceptWithExecpolicyAmendment" => {
                    exec_amendment(inner.get("execpolicy_amendment")?).map(CommandDecision::Execpolicy)
                }
                "applyNetworkPolicyAmendment" => {
                    network_amendment(inner.get("network_policy_amendment")?).map(CommandDecision::Network)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn command_ask(params: &Value) -> Option<CommandAsk> {
    let map = obj(params)?;
    if !ids_ok(map) {
        return None;
    }
    let kind = match map.get("kind") {
        None | Some(Value::Null) => CommandKind::Command,
        Some(value) => match value.as_str()? {
            "command" => CommandKind::Command,
            "humanCommand" => CommandKind::HumanCommand,
            "writeStdin" => CommandKind::WriteStdin,
            _ => return None,
        },
    };
    let network = match map.get("networkApprovalContext") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let context = obj(value)?;
            Some((req_str(context, "host")?, req_str(context, "protocol")?))
        }
    };
    let additional_permissions = match map.get("additionalPermissions") {
        None | Some(Value::Null) => None,
        Some(value) => Some(permission_summary(value)?),
    };
    let offered = match map.get("availableDecisions") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let list: Option<Vec<CommandDecision>> = value.as_array()?.iter().map(command_decision).collect();
            Some(list?)
        }
    };
    let execpolicy = match map.get("proposedExecpolicyAmendment") {
        None | Some(Value::Null) => None,
        Some(value) => Some(exec_amendment(value)?),
    };
    let network_amendments = match map.get("proposedNetworkPolicyAmendments") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => {
            let list: Option<Vec<NetworkAmendment>> = value.as_array()?.iter().map(network_amendment).collect();
            list?
        }
    };
    Some(CommandAsk {
        kind,
        command: opt_str(map, "command").ok()?,
        cwd: opt_str(map, "cwd").ok()?,
        reason: opt_str(map, "reason").ok()?,
        network,
        additional_permissions,
        offered,
        execpolicy,
        network_amendments,
    })
}

fn file_ask(params: &Value) -> Option<FileAsk> {
    let map = obj(params)?;
    if !ids_ok(map) {
        return None;
    }
    Some(FileAsk { reason: opt_str(map, "reason").ok()?, grant_root: opt_str(map, "grantRoot").ok()? })
}

fn paths(value: Option<&Value>) -> Option<Vec<String>> {
    match value {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(value) => value.as_array()?.iter().map(|v| v.as_str().map(str::to_owned)).collect(),
    }
}

/// A readable list of what a permission profile asks (network, file reads and writes).
fn permission_summary(value: &Value) -> Option<String> {
    let map = obj(value)?;
    let mut lines = Vec::new();
    match map.get("network") {
        None | Some(Value::Null) => {}
        Some(network) => match obj(network)?.get("enabled") {
            Some(Value::Bool(true)) => lines.push("Network access".to_owned()),
            Some(Value::Bool(false)) => lines.push("No network access".to_owned()),
            None | Some(Value::Null) => lines.push("Network settings".to_owned()),
            Some(_) => return None,
        },
    }
    match map.get("fileSystem") {
        None | Some(Value::Null) => {}
        Some(fs) => {
            let fs = obj(fs)?;
            for path in paths(fs.get("read"))? {
                lines.push(format!("Read {path}"));
            }
            for path in paths(fs.get("write"))? {
                lines.push(format!("Write {path}"));
            }
            if fs.get("entries").is_some_and(|e| e.as_array().is_some_and(|a| !a.is_empty())) {
                lines.push("Other file access rules".to_owned());
            }
        }
    }
    if lines.is_empty() {
        lines.push("No permissions".to_owned());
    }
    Some(clip(&lines.join("\n")))
}

fn permissions_ask(params: &Value) -> Option<PermissionsAsk> {
    let map = obj(params)?;
    if !ids_ok(map) {
        return None;
    }
    let requested = map.get("permissions")?;
    let profile = obj(requested)?;
    let summary = permission_summary(requested)?;
    // The pinned TUI grants what was asked: `network` as `{enabled}`, `fileSystem` unchanged.
    let mut grant = Map::new();
    if let Some(network) = profile.get("network").filter(|v| !v.is_null()) {
        grant
            .insert("network".into(), json!({"enabled": obj(network)?.get("enabled").cloned().unwrap_or(Value::Null)}));
    }
    if let Some(fs) = profile.get("fileSystem").filter(|v| !v.is_null()) {
        grant.insert("fileSystem".into(), fs.clone());
    }
    Some(PermissionsAsk {
        reason: opt_str(map, "reason").ok()?,
        cwd: opt_str(map, "cwd").ok()?,
        summary,
        grant: Value::Object(grant).to_string(),
    })
}

fn persist(meta: Option<&Map<String, Value>>, mode: &str) -> bool {
    match meta.and_then(|m| m.get("persist")) {
        Some(Value::String(value)) => value == mode,
        Some(Value::Array(values)) => values.iter().filter_map(Value::as_str).any(|v| v == mode),
        _ => false,
    }
}

fn mcp_ask(params: &Value) -> CodexAsk {
    let decline = CodexResponse::Mcp { action: McpAction::Decline, meta: McpMeta::None };
    let Some(map) = obj(params) else {
        return unsupported("unreadable MCP request", CodexResponse::Unsupported);
    };
    let (Some(server), Some(message), Some(mode)) =
        (req_str(map, "serverName"), req_str(map, "message"), req_str(map, "mode"))
    else {
        return unsupported("unreadable MCP request", CodexResponse::Unsupported);
    };
    if !map.get("threadId").is_some_and(Value::is_string) {
        return unsupported("unreadable MCP request", CodexResponse::Unsupported);
    }
    let meta = map.get("_meta").and_then(Value::as_object);
    match mode.as_str() {
        "url" => {
            let Some(url) = req_str(map, "url").filter(|u| !u.chars().any(char::is_control)) else {
                return unsupported("unreadable MCP link", decline);
            };
            let Some(host) = url_host(&url) else {
                return unsupported(format!("MCP link from {server}"), decline);
            };
            CodexAsk::Mcp(McpAsk { server, message, mode: McpMode::Url { url, host } })
        }
        "form" | "openai/form" | "openaiForm" => {
            let empty = map
                .get("requestedSchema")
                .and_then(Value::as_object)
                .is_some_and(|s| s.get("properties").and_then(Value::as_object).is_none_or(Map::is_empty));
            let suggestion =
                meta.and_then(|m| m.get("codex_approval_kind")).and_then(Value::as_str) == Some("tool_suggestion");
            if !empty || suggestion {
                // A form with fields (or a tool suggestion): RF Code has no form; declined.
                return unsupported(format!("MCP form from {server}"), decline);
            }
            let tool_call =
                meta.and_then(|m| m.get("codex_approval_kind")).and_then(Value::as_str) == Some("mcp_tool_call");
            CodexAsk::Mcp(McpAsk {
                server,
                message,
                mode: McpMode::Approval {
                    tool_call,
                    persist_session: persist(meta, "session"),
                    persist_always: persist(meta, "always"),
                },
            })
        }
        _ => unsupported(format!("MCP request from {server}"), decline),
    }
}

// ── answers ─────────────────────────────────────────────────────────────────────────────────

fn raw(text: &str) -> Value {
    // Our own text from the request, valid JSON by construction.
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn command_decision_value(decision: &CommandDecision) -> Value {
    match decision {
        CommandDecision::Accept => json!("accept"),
        CommandDecision::AcceptForSession => json!("acceptForSession"),
        CommandDecision::Decline => json!("decline"),
        CommandDecision::Cancel => json!("cancel"),
        CommandDecision::Execpolicy(amendment) => {
            json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": raw(&amendment.raw)}})
        }
        CommandDecision::Network(amendment) => {
            json!({"applyNetworkPolicyAmendment": {"network_policy_amendment": raw(&amendment.raw)}})
        }
    }
}

/// The pinned response body, or `None` for a JSON-RPC error (not supported).
pub(crate) fn response_body(response: &CodexResponse) -> Option<Value> {
    Some(match response {
        CodexResponse::Command(decision) => json!({"decision": command_decision_value(decision)}),
        CodexResponse::File(decision) => json!({"decision": match decision {
            FileDecision::Accept => "accept",
            FileDecision::AcceptForSession => "acceptForSession",
            FileDecision::Decline => "decline",
            FileDecision::Cancel => "cancel",
        }}),
        CodexResponse::Permissions { grant, session, strict } => {
            let mut body = json!({
                "permissions": grant.as_deref().map_or_else(|| json!({}), raw),
                "scope": if *session { "session" } else { "turn" },
            });
            if *strict {
                body["strictAutoReview"] = json!(true);
            }
            body
        }
        CodexResponse::Mcp { action, meta } => json!({
            "action": match action {
                McpAction::Accept => "accept",
                McpAction::Decline => "decline",
                McpAction::Cancel => "cancel",
            },
            "content": null,
            "_meta": match meta {
                McpMeta::None => Value::Null,
                McpMeta::PersistSession => json!({"persist": "session"}),
                McpMeta::PersistAlways => json!({"persist": "always"}),
                McpMeta::UserCancel => json!({"codex_approval_cancellation_reason": "user"}),
            },
        }),
        CodexResponse::Unsupported => return None,
    })
}

/// The one JSON-RPC answer line for a Codex server request.
pub(crate) fn response_line(id: &RequestId, response: &CodexResponse) -> Result<Vec<u8>, serde_json::Error> {
    let id = crate::jsonrpc::request_id_value(id);
    let value = match response_body(response) {
        Some(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        None => json!({"jsonrpc": "2.0", "id": id,
            "error": {"code": -32601, "message": "RF Code does not support this request"}}),
    };
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

// ── notifications ───────────────────────────────────────────────────────────────────────────

fn known_notification(method: &str, params: &Value) -> Option<CodexEventKind> {
    let map = obj(params)?;
    let thread = || req_str(map, "threadId");
    Some(match method {
        "thread/started" => {
            let t = obj(map.get("thread")?)?;
            let parent = match t.get("parentThreadId") {
                None | Some(Value::Null) => None,
                Some(value) => Some(value.as_str()?.to_owned()),
            };
            CodexEventKind::ThreadStarted { thread_id: req_str(t, "id")?, parent }
        }
        "item/agentMessage/delta" => CodexEventKind::AgentDelta {
            thread_id: thread()?,
            item_id: req_str(map, "itemId")?,
            delta: req_str(map, "delta")?,
        },
        "item/started" | "item/completed" => {
            let thread_id = thread()?;
            let item = item_of(map.get("item")?).unwrap_or_else(|| unreadable_item(map.get("item")));
            CodexEventKind::Item { thread_id, item }
        }
        "serverRequest/resolved" => {
            let request_id = match map.get("requestId")? {
                Value::String(id) => RequestId::Str(id.clone()),
                Value::Number(n) => RequestId::Int(n.as_i64()?),
                _ => return None,
            };
            CodexEventKind::Resolved { thread_id: Some(thread()?), request_id }
        }
        "error" => {
            let error = obj(map.get("error")?)?;
            let message = req_str(error, "message")?;
            let retry = map.get("willRetry").and_then(Value::as_bool).unwrap_or(false);
            let title = if retry { "Codex reported an error and will retry" } else { "Codex reported an error" };
            let turn = req_str(map, "turnId").unwrap_or_default();
            let item = CodexItem {
                id: format!("error:{turn}"),
                kind: CodexItemKind::Shown,
                title: title.into(),
                body: clip(&message),
                error: true,
                children: Vec::new(),
            };
            CodexEventKind::Item { thread_id: thread()?, item }
        }
        _ => CodexEventKind::Activity { thread_id: map.get("threadId").and_then(Value::as_str).map(str::to_owned) },
    })
}

fn unreadable_item(item: Option<&Value>) -> CodexItem {
    let kind = item.and_then(|i| i.get("type")).and_then(Value::as_str).unwrap_or("item");
    CodexItem {
        id: item.and_then(|i| i.get("id")).and_then(Value::as_str).unwrap_or("").to_owned(),
        kind: CodexItemKind::Shown,
        title: "Codex sent an item RF Code cannot show".into(),
        body: clip(kind),
        error: true,
        children: Vec::new(),
    }
}

fn shown(id: String, title: String, body: String, error: bool, children: Vec<String>) -> CodexItem {
    CodexItem { id, kind: CodexItemKind::Shown, title: clip(&title), body: clip(&body), error, children }
}

fn status_word(status: &str) -> (&'static str, bool) {
    match status {
        "inProgress" => ("running", false),
        "completed" => ("done", false),
        "failed" => ("failed", true),
        "declined" => ("declined", true),
        "interrupted" => ("interrupted", true),
        _ => ("unknown status", true),
    }
}

/// One `ThreadItem` as the transcript shows it. `None`: a known type whose fields cannot be read.
fn item_of(value: &Value) -> Option<CodexItem> {
    let map = obj(value)?;
    let id = req_str(map, "id")?;
    let kind = req_str(map, "type")?;
    Some(match kind.as_str() {
        "userMessage" => CodexItem {
            id,
            kind: CodexItemKind::UserMessage,
            title: String::new(),
            body: String::new(),
            error: false,
            children: Vec::new(),
        },
        "agentMessage" => CodexItem {
            id,
            kind: CodexItemKind::AgentMessage(req_str(map, "text")?),
            title: String::new(),
            body: String::new(),
            error: false,
            children: Vec::new(),
        },
        "commandExecution" => {
            let command = req_str(map, "command")?;
            let (word, failed) = status_word(&req_str(map, "status")?);
            let exit = match map.get("exitCode") {
                None | Some(Value::Null) => None,
                Some(code) => Some(code.as_i64()?),
            };
            let mut body = opt_str(map, "aggregatedOutput").ok()?.unwrap_or_default();
            if let Some(code) = exit {
                body.push_str(&format!("\nExit code {code}"));
            }
            shown(id, format!("Command ({word}): {command}"), body, failed || exit.is_some_and(|c| c != 0), vec![])
        }
        "fileChange" => {
            let (word, failed) = status_word(&req_str(map, "status")?);
            let mut body = String::new();
            for change in map.get("changes")?.as_array()? {
                let change = obj(change)?;
                let what = obj(change.get("kind")?)?.get("type")?.as_str()?;
                body.push_str(&format!("{} ({what})\n{}\n", req_str(change, "path")?, req_str(change, "diff")?));
            }
            shown(id, format!("File changes ({word})"), body, failed, vec![])
        }
        "mcpToolCall" => {
            let (word, mut failed) = status_word(&req_str(map, "status")?);
            let body = match map.get("error").and_then(Value::as_object) {
                Some(error) => {
                    failed = true;
                    req_str(error, "message")?
                }
                None => match map.get("result") {
                    None | Some(Value::Null) => String::new(),
                    Some(result) => result.get("content").map_or_else(String::new, Value::to_string),
                },
            };
            let title = format!("MCP tool ({word}): {} / {}", req_str(map, "server")?, req_str(map, "tool")?);
            shown(id, title, body, failed, vec![])
        }
        "collabAgentToolCall" => {
            let (word, failed) = status_word(&req_str(map, "status")?);
            let receivers = paths(map.get("receiverThreadIds"))?;
            let mut body = opt_str(map, "prompt").ok()?.unwrap_or_default();
            if !receivers.is_empty() {
                body.push_str(&format!("\nSubtasks: {}", receivers.join(", ")));
            }
            let title = format!("Subtask tool ({word}): {}", req_str(map, "tool")?);
            shown(id, title, body, failed, receivers)
        }
        "subAgentActivity" => {
            let thread = req_str(map, "agentThreadId")?;
            let title = format!("Subtask {}: {}", req_str(map, "kind")?, req_str(map, "agentPath")?);
            shown(id, title, format!("Thread {thread}"), false, vec![thread])
        }
        "plan" => shown(id, "Plan".into(), req_str(map, "text")?, false, vec![]),
        "reasoning" => {
            let summary = paths(map.get("summary"))?;
            shown(id, "Reasoning".into(), summary.join("\n"), false, vec![])
        }
        "contextCompaction" => shown(id, "Codex compacted the conversation".into(), String::new(), false, vec![]),
        // Pinned types RF Code does not show yet: an error note, never silence.
        other => shown(id, "RF Code does not show this Codex item yet".into(), other.to_owned(), true, vec![]),
    })
}

// ── consent ─────────────────────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct WireTuple {
    consent_version: String,
    consent_sha256: String,
    exact_cli_version: String,
    schema_sha256: String,
    connection_contract_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireConsent {
    tuple: WireTuple,
    accepted: bool,
}

fn tuple_value(tuple: &ConsentTuple) -> Value {
    json!({
        "consentVersion": tuple.consent_version,
        "consentSha256": tuple.consent_sha256,
        "exactCliVersion": tuple.exact_cli_version,
        "schemaSha256": tuple.schema_sha256,
        "connectionContractSha256": tuple.contract_sha256,
    })
}

pub(crate) fn consent_set_params(tuple: &ConsentTuple, accepted: bool) -> Value {
    json!({"tuple": tuple_value(tuple), "accepted": accepted})
}

/// `{tuple, accepted}`, strictly: unique keys, no unknown key, short single-line strings.
pub(crate) fn consent_reply(result: &str) -> Option<ReplyBody> {
    if !unique_keys(result) {
        return None;
    }
    let wire: WireConsent = serde_json::from_str(result).ok()?;
    let t = wire.tuple;
    let texts =
        [&t.consent_version, &t.consent_sha256, &t.exact_cli_version, &t.schema_sha256, &t.connection_contract_sha256];
    if !texts.iter().all(|text| id_text(text)) {
        return None;
    }
    Some(ReplyBody::CodexConsent {
        tuple: ConsentTuple {
            consent_version: t.consent_version,
            consent_sha256: t.consent_sha256,
            exact_cli_version: t.exact_cli_version,
            schema_sha256: t.schema_sha256,
            contract_sha256: t.connection_contract_sha256,
        },
        accepted: wire.accepted,
    })
}

// ── memory ceiling ──────────────────────────────────────────────────────────────────────────

/// The engine text one Codex event holds (for the event queue's byte ceiling): every string, and
/// the request's own size (it is boxed).
pub(crate) fn event_bytes(event: &CodexEvent) -> usize {
    let opt = |text: &Option<String>| text.as_deref().map_or(0, str::len);
    let id = |id: &RequestId| match id {
        RequestId::Str(text) => text.len(),
        RequestId::Int(_) => 0,
    };
    let kind = match &event.kind {
        CodexEventKind::Request(request) => {
            std::mem::size_of::<CodexRequest>()
                + id(&request.request_id)
                + request.session_id.len()
                + request.method.len()
                + opt(&request.thread_id)
                + opt(&request.turn_id)
                + opt(&request.item_id)
                + ask_bytes(&request.ask)
        }
        CodexEventKind::AgentDelta { thread_id, item_id, delta } => thread_id.len() + item_id.len() + delta.len(),
        CodexEventKind::Item { thread_id, item } => {
            let text = match &item.kind {
                CodexItemKind::AgentMessage(text) => text.len(),
                _ => 0,
            };
            thread_id.len()
                + item.id.len()
                + item.title.len()
                + item.body.len()
                + text
                + item.children.iter().map(|c| c.len() + 24).sum::<usize>()
        }
        CodexEventKind::ThreadStarted { thread_id, parent } => thread_id.len() + opt(parent),
        CodexEventKind::Resolved { thread_id, request_id } => opt(thread_id) + id(request_id),
        CodexEventKind::Activity { thread_id } => opt(thread_id),
        CodexEventKind::Unreadable { method, thread_id } => method.len() + opt(thread_id),
    };
    event.session_id.len() + event.root_thread_id.len() + kind
}

fn ask_bytes(ask: &CodexAsk) -> usize {
    let opt = |text: &Option<String>| text.as_deref().map_or(0, str::len);
    let decision = |d: &CommandDecision| match d {
        CommandDecision::Execpolicy(a) => a.raw.len() + a.prefix.len(),
        CommandDecision::Network(a) => a.raw.len() + a.host.len(),
        _ => 0,
    } + std::mem::size_of::<CommandDecision>();
    match ask {
        CodexAsk::Command(c) => {
            opt(&c.command)
                + opt(&c.cwd)
                + opt(&c.reason)
                + c.network.as_ref().map_or(0, |(h, p)| h.len() + p.len())
                + opt(&c.additional_permissions)
                + c.offered.as_ref().map_or(0, |list| list.iter().map(decision).sum())
                + c.execpolicy.as_ref().map_or(0, |a| a.raw.len() + a.prefix.len())
                + c.network_amendments.iter().map(|a| a.raw.len() + a.host.len() + 64).sum::<usize>()
        }
        CodexAsk::File(f) => opt(&f.reason) + opt(&f.grant_root),
        CodexAsk::Permissions(p) => opt(&p.reason) + opt(&p.cwd) + p.summary.len() + p.grant.len(),
        CodexAsk::Mcp(m) => {
            m.server.len()
                + m.message.len()
                + match &m.mode {
                    McpMode::Url { url, host } => url.len() + host.len(),
                    McpMode::Approval { .. } => 0,
                }
        }
        CodexAsk::Unsupported(u) => u.what.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(method: &str, params: Value) -> String {
        json!({"sessionId": "s1", "rootThreadId": "thr_root", "method": method, "params": params}).to_string()
    }

    fn ask(method: &str, params: Value) -> CodexAsk {
        let event = server_request(RequestId::Int(7), Some(&env(method, params))).expect("envelope");
        let CodexEventKind::Request(request) = event.kind else { panic!("not a request") };
        request.ask
    }

    fn cmd(extra: Value) -> Value {
        let mut base = json!({"threadId": "thr_root", "turnId": "t1", "itemId": "i1", "startedAtMs": 1,
            "environmentId": "e"});
        for (k, v) in extra.as_object().unwrap() {
            base[k] = v.clone();
        }
        base
    }

    fn body(line: &[u8]) -> Value {
        serde_json::from_slice(line).unwrap()
    }

    #[test]
    fn c2_envelope_is_strict() {
        let good = env("item/fileChange/requestApproval", cmd(json!({})));
        assert!(server_request(RequestId::Int(1), Some(&good)).is_some());
        let unknown = json!({"sessionId": "s", "rootThreadId": "r", "method": "m", "params": {}, "x": 1}).to_string();
        assert!(server_request(RequestId::Int(1), Some(&unknown)).is_none());
        let dup = r#"{"sessionId":"s","sessionId":"t","rootThreadId":"r","method":"m","params":{}}"#;
        assert!(notification(Some(dup)).is_none());
        // A repeated key inside `params` (free JSON) is caught too, not silently last-wins.
        let nested = r#"{"sessionId":"s","rootThreadId":"r","method":"item/fileChange/requestApproval","params":{"threadId":"a","threadId":"b","turnId":"t","itemId":"i"}}"#;
        assert!(server_request(RequestId::Int(1), Some(nested)).is_none());
        let nested_note = r#"{"sessionId":"s","rootThreadId":"r","method":"thread/started","params":{"x":1,"x":2}}"#;
        assert!(notification(Some(nested_note)).is_none());
        let missing = json!({"sessionId": "s", "method": "m", "params": {}}).to_string();
        assert!(notification(Some(&missing)).is_none());
        let control = json!({"sessionId": "s\n", "rootThreadId": "r", "method": "m", "params": {}}).to_string();
        assert!(notification(Some(&control)).is_none());
        assert!(notification(None).is_none());
    }

    #[test]
    fn c2_command_ask_reads_the_pin_fields() {
        let ask = ask(
            "item/commandExecution/requestApproval",
            cmd(
                json!({"command": "ls", "cwd": "/w", "networkApprovalContext": {"host": "a.example.com", "protocol": "https"},
                "proposedExecpolicyAmendment": ["git", "push"],
                "proposedNetworkPolicyAmendments": [{"host": "a.example.com", "action": "allow"}],
                "availableDecisions": ["accept", {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["git", "push"]}}, "cancel"]}),
            ),
        );
        let CodexAsk::Command(c) = ask else { panic!("{ask:?}") };
        assert_eq!(c.kind, CommandKind::Command);
        assert_eq!(c.network, Some(("a.example.com".into(), "https".into())));
        assert_eq!(c.execpolicy.as_ref().unwrap().prefix, "git push");
        assert!(c.network_amendments[0].allow);
        assert_eq!(c.offered.as_ref().unwrap().len(), 3);
        let human = ask_of("item/commandExecution/requestApproval", &cmd(json!({"kind": "humanCommand"})));
        assert!(matches!(human, CodexAsk::Command(CommandAsk { kind: CommandKind::HumanCommand, .. })));
        let bad = ask_of("item/commandExecution/requestApproval", &cmd(json!({"kind": "robot"})));
        assert!(matches!(bad, CodexAsk::Unsupported(_)));
        let bad = ask_of("item/commandExecution/requestApproval", &cmd(json!({"availableDecisions": ["yes"]})));
        assert!(matches!(bad, CodexAsk::Unsupported(_)));
    }

    #[test]
    fn c2_unsupported_requests_are_refused() {
        for method in [
            "item/tool/requestUserInput",
            "item/tool/call",
            "account/chatgptAuthTokens/refresh",
            "attestation/generate",
            "made/up",
        ] {
            let CodexAsk::Unsupported(u) = ask(method, cmd(json!({}))) else { panic!("{method}") };
            assert_eq!(u.refusal, CodexResponse::Unsupported, "{method}");
        }
        let form = json!({"threadId": "thr_root", "turnId": null, "serverName": "srv", "mode": "form",
            "message": "Name?", "requestedSchema": {"type": "object", "properties": {"name": {"type": "string"}}}});
        let CodexAsk::Unsupported(u) = ask("mcpServer/elicitation/request", form) else { panic!() };
        assert_eq!(u.refusal, CodexResponse::Mcp { action: McpAction::Decline, meta: McpMeta::None });
    }

    #[test]
    fn c2_mcp_approval_and_url() {
        let approval = json!({"threadId": "thr_root", "turnId": "t", "serverName": "srv", "mode": "form",
            "message": "Run tool?", "requestedSchema": {"type": "object", "properties": {}},
            "_meta": {"codex_approval_kind": "mcp_tool_call", "persist": ["session", "always"]}});
        let CodexAsk::Mcp(m) = ask("mcpServer/elicitation/request", approval) else { panic!() };
        assert_eq!(m.mode, McpMode::Approval { tool_call: true, persist_session: true, persist_always: true });
        let url = json!({"threadId": "thr_root", "turnId": "t", "serverName": "srv", "mode": "url",
            "message": "Sign in", "url": "https://login.example.com:8443/a?b=c", "elicitationId": "e"});
        let CodexAsk::Mcp(m) = ask("mcpServer/elicitation/request", url) else { panic!() };
        assert!(matches!(m.mode, McpMode::Url { ref host, .. } if host == "login.example.com"));
    }

    #[test]
    fn c2_permissions_grant_matches_the_tui() {
        let params = cmd(json!({"cwd": "/w", "reason": null,
            "permissions": {"network": {"enabled": true}, "fileSystem": {"read": ["/a"], "write": null}}}));
        let CodexAsk::Permissions(p) = ask("item/permissions/requestApproval", params) else { panic!() };
        assert_eq!(
            body(p.grant.as_bytes()),
            json!({"network": {"enabled": true}, "fileSystem": {"read": ["/a"], "write": null}})
        );
        assert!(p.summary.contains("Network access") && p.summary.contains("Read /a"));
    }

    #[test]
    fn c2_responses_are_the_pin_bodies() {
        let line = |id: RequestId, r: CodexResponse| body(&response_line(&id, &r).unwrap());
        assert_eq!(
            line(RequestId::Int(7), CodexResponse::Command(CommandDecision::AcceptForSession)),
            json!({"jsonrpc": "2.0", "id": 7, "result": {"decision": "acceptForSession"}})
        );
        assert_eq!(
            line(RequestId::Str("7".into()), CodexResponse::Command(CommandDecision::Decline))["id"],
            json!("7")
        );
        let exec = ExecAmendment { raw: r#"["git","push"]"#.into(), prefix: "git push".into() };
        assert_eq!(
            line(RequestId::Int(1), CodexResponse::Command(CommandDecision::Execpolicy(exec)))["result"],
            json!({"decision": {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["git", "push"]}}})
        );
        let net = NetworkAmendment { raw: r#"{"host":"h","action":"deny"}"#.into(), host: "h".into(), allow: false };
        assert_eq!(
            line(RequestId::Int(1), CodexResponse::Command(CommandDecision::Network(net)))["result"],
            json!({"decision": {"applyNetworkPolicyAmendment": {"network_policy_amendment": {"host": "h", "action": "deny"}}}})
        );
        assert_eq!(
            line(RequestId::Int(1), CodexResponse::File(FileDecision::Cancel))["result"],
            json!({"decision": "cancel"})
        );
        assert_eq!(
            line(
                RequestId::Int(1),
                CodexResponse::Permissions {
                    grant: Some(r#"{"network":{"enabled":true}}"#.into()),
                    session: true,
                    strict: false
                }
            )["result"],
            json!({"permissions": {"network": {"enabled": true}}, "scope": "session"})
        );
        assert_eq!(
            line(RequestId::Int(1), CodexResponse::Permissions { grant: None, session: false, strict: false })["result"],
            json!({"permissions": {}, "scope": "turn"})
        );
        assert_eq!(
            line(RequestId::Int(1), CodexResponse::Mcp { action: McpAction::Accept, meta: McpMeta::PersistAlways })["result"],
            json!({"action": "accept", "content": null, "_meta": {"persist": "always"}})
        );
        assert_eq!(
            line(RequestId::Int(1), CodexResponse::Mcp { action: McpAction::Cancel, meta: McpMeta::UserCancel })["result"],
            json!({"action": "cancel", "content": null, "_meta": {"codex_approval_cancellation_reason": "user"}})
        );
        let refused = line(RequestId::Int(9), CodexResponse::Unsupported);
        assert_eq!(refused["error"]["code"], json!(-32601));
        assert!(refused.get("result").is_none());
    }

    fn note(method: &str, params: Value) -> CodexEventKind {
        notification(Some(&env(method, params))).expect("envelope").kind
    }

    #[test]
    fn c2_notifications_map_to_events() {
        assert_eq!(
            note("thread/started", json!({"thread": {"id": "c1", "parentThreadId": "thr_root"}})),
            CodexEventKind::ThreadStarted { thread_id: "c1".into(), parent: Some("thr_root".into()) }
        );
        assert_eq!(
            note("serverRequest/resolved", json!({"threadId": "thr_root", "requestId": 7})),
            CodexEventKind::Resolved { thread_id: Some("thr_root".into()), request_id: RequestId::Int(7) }
        );
        assert_eq!(
            note("turn/started", json!({"threadId": "c1"})),
            CodexEventKind::Activity { thread_id: Some("c1".into()) }
        );
        assert!(matches!(note("made/up", json!({"threadId": "c1"})), CodexEventKind::Unreadable { .. }));
        assert!(matches!(note("item/agentMessage/delta", json!({"threadId": 1})), CodexEventKind::Unreadable { .. }));
        let CodexEventKind::Item { item, .. } = note(
            "error",
            json!({"threadId": "thr_root", "turnId": "t",
            "willRetry": true, "error": {"message": "boom"}}),
        ) else {
            panic!()
        };
        assert!(item.error && item.body == "boom");
    }

    #[test]
    fn c2_items_are_shown_or_flagged() {
        let item = |value: Value| {
            let CodexEventKind::Item { item, .. } =
                note("item/completed", json!({"threadId": "thr_root", "turnId": "t", "item": value}))
            else {
                panic!()
            };
            item
        };
        let run = item(json!({"type": "commandExecution", "id": "i", "command": "false", "cwd": "/",
            "status": "completed", "aggregatedOutput": "x", "exitCode": 1}));
        assert!(run.error && run.body.contains("Exit code 1"));
        let collab = item(json!({"type": "collabAgentToolCall", "id": "c", "tool": "spawn", "status": "completed",
            "senderThreadId": "thr_root", "receiverThreadIds": ["c1", "c2"], "prompt": null}));
        assert_eq!(collab.children, vec!["c1".to_owned(), "c2".to_owned()]);
        let sub = item(json!({"type": "subAgentActivity", "id": "s", "kind": "started", "agentThreadId": "c3",
            "agentPath": "/a"}));
        assert_eq!(sub.children, vec!["c3".to_owned()]);
        let mcp = item(json!({"type": "mcpToolCall", "id": "m", "server": "srv", "tool": "t", "status": "failed",
            "result": null, "error": {"message": "nope"}}));
        assert!(mcp.error && mcp.body == "nope");
        let other = item(json!({"type": "imageView", "id": "v"}));
        assert!(other.error && other.body == "imageView");
        let broken = item(json!({"type": "commandExecution", "id": "b"}));
        assert!(broken.error);
        assert_eq!(
            item(json!({"type": "agentMessage", "id": "a", "text": "hi"})).kind,
            CodexItemKind::AgentMessage("hi".into())
        );
    }

    #[test]
    fn c2_consent_reply_is_strict() {
        let good = json!({"tuple": {"consentVersion": "v", "consentSha256": "a", "exactCliVersion": "0.177.1",
            "schemaSha256": "s", "connectionContractSha256": "c"}, "accepted": false})
        .to_string();
        assert!(matches!(consent_reply(&good), Some(ReplyBody::CodexConsent { accepted: false, .. })));
        let extra = good.replacen("\"accepted\"", "\"x\":1,\"accepted\"", 1);
        assert!(consent_reply(&extra).is_none());
        let dup = good.replacen("\"accepted\":false", "\"accepted\":false,\"accepted\":true", 1);
        assert!(consent_reply(&dup).is_none());
        let tuple = ConsentTuple {
            consent_version: "v".into(),
            consent_sha256: "a".into(),
            exact_cli_version: "0.177.1".into(),
            schema_sha256: "s".into(),
            contract_sha256: "c".into(),
        };
        assert_eq!(consent_set_params(&tuple, true).to_string(), good.replace("false", "true"));
    }
}
