//! G4-C2 Codex wire (FORGE engine ↔ client contract v1.1, pinned Codex CLI 0.177.1 app-server v2).
//!
//! The engine owns every Codex question: it reads Codex's request, builds the TUI menu and the
//! answer, keeps the deadline and the watchdog. The client only shows and picks:
//! - notification `_rf/codex/event` — one `UiEvent` (`request`, `closed`, `activity`, `notice`,
//!   `error`, `authExpired`, `discarded`), read strictly: duplicate keys, an unknown or missing
//!   key, a bad enum or a bad key end the run as a protocol violation;
//! - request `_rf/codex/respond {key, index, fields?}` and `_rf/codex/dismiss {key}`, both
//!   answered `{key, delivery: "queued"}`.
//!
//! `key = {generation: u64, id: i64 | string}` stays lossless: `7` and `"7"` are different keys,
//! and nothing is coerced, rounded or re-typed on the way back. The inner pin JSON (`params`,
//! `boundItem`, `choices[].response`) is read for display only; a supported question whose params
//! RF Code cannot read shows as such, never with guessed text.
//!
//! Consent: `_rf/codex/consent/get {}` and `_rf/codex/consent/set {tuple, accepted}` both answer
//! `{tuple, accepted}` (strict).

use rf_code_state::{
    CODEX_ERROR_CODES, CloseReason, CodexAsk, CodexChoice, CodexEvent, CodexEventKind, CodexField, CodexFields,
    CodexItem, CodexItemKind, CodexKey, CodexQuestion, CodexRequest, CodexValue, CommandAsk, CommandKind, ConsentTuple,
    Delivery, FileAsk, McpAsk, McpMode, PermissionsAsk, ReplyBody, RequestId, StallCode, clip, url_host,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::connection::unique_keys;

pub(crate) const EVENT: &str = "_rf/codex/event";
pub(crate) const RESPOND: &str = "_rf/codex/respond";
pub(crate) const DISMISS: &str = "_rf/codex/dismiss";
pub(crate) const CONSENT_GET: &str = "_rf/codex/consent/get";
pub(crate) const CONSENT_SET: &str = "_rf/codex/consent/set";

/// Longest string id, session id or method the engine sends (UTF-8 bytes).
const ID_MAX: usize = 256;
const INPUT: &str = "item/tool/requestUserInput";

/// The pinned server requests (`server_request_definitions!`, 10). Five are supported; the
/// engine closes the others itself (`unsupported`). An unlisted name is a protocol violation.
const REQUESTS: [&str; 10] = [
    "item/commandExecution/requestApproval",
    "item/fileChange/requestApproval",
    "item/tool/requestUserInput",
    "mcpServer/elicitation/request",
    "item/permissions/requestApproval",
    "item/tool/call",
    "account/chatgptAuthTokens/refresh",
    "attestation/generate",
    "applyPatchApproval",
    "execCommandApproval",
];

/// The two internal-only names among the 90: the engine drops them, so one here is a violation.
const INTERNAL: [&str; 2] = ["rawResponseItem/completed", "rawResponse/completed"];

/// The pinned server notifications (`server_notification_definitions!`, wire names). The 88
/// public ones (all but [`INTERNAL`]) may arrive as `activity` with origin `notification`.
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

// ── key ─────────────────────────────────────────────────────────────────────────────────────

fn id_text(text: &str) -> bool {
    !text.is_empty() && text.len() <= ID_MAX && !text.chars().any(char::is_control)
}

/// A JSON-RPC id exactly as typed: an integer in the i64 range or a short string. `7.0`, `1e3`,
/// an integer past i64, `null`, a bool, an array or an object is no id.
fn request_id(value: &Value) -> Option<RequestId> {
    match value {
        Value::String(text) if id_text(text) => Some(RequestId::Str(text.clone())),
        Value::Number(number) => number.as_i64().map(RequestId::Int),
        _ => None,
    }
}

/// `{generation: u64, id}`, exactly those two keys.
fn key_of(value: &Value) -> Option<CodexKey> {
    let map = exact(value, &["generation", "id"])?;
    Some(CodexKey { generation: map.get("generation")?.as_u64()?, id: request_id(map.get("id")?)? })
}

fn key_value(key: &CodexKey) -> Value {
    json!({"generation": key.generation, "id": crate::jsonrpc::request_id_value(&key.id)})
}

/// An object with exactly `keys` (no unknown key, none missing).
fn exact<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    let map = value.as_object()?;
    (map.len() == keys.len() && keys.iter().all(|key| map.contains_key(*key))).then_some(map)
}

fn generation(map: &Map<String, Value>) -> Option<u64> {
    map.get("generation")?.as_u64()
}

// ── events ──────────────────────────────────────────────────────────────────────────────────

/// `_rf/codex/event`. `None`: not a contract event (a protocol violation).
pub(crate) fn event(params: Option<&str>) -> Option<CodexEvent> {
    let text = params?;
    if !unique_keys(text) {
        return None;
    }
    let value: Value = serde_json::from_str(text).ok()?;
    match value.get("type")?.as_str()? {
        "request" => request_event(&value),
        "closed" => {
            let map = exact(&value, &["type", "key", "reason", "message", "delivery"])?;
            let key = key_of(map.get("key")?)?;
            let reason = CloseReason::from_wire(map.get("reason")?.as_str()?)?;
            let message = match map.get("message")? {
                Value::Null => None,
                Value::String(text) => Some(clip(text)),
                _ => return None,
            };
            let delivery = Delivery::from_wire(map.get("delivery")?.as_str()?)?;
            let generation = key.generation;
            Some(CodexEvent { generation, kind: CodexEventKind::Closed { key, reason, message, delivery } })
        }
        "activity" => {
            let map = exact(&value, &["type", "origin", "generation", "method", "params"])?;
            let generation = generation(map)?;
            let method = map.get("method")?.as_str()?;
            let params = map.get("params")?;
            let kind = match map.get("origin")?.as_str()? {
                "notification" => notification(method, params)?,
                "response" if method == "thread/start" => {
                    let thread = obj(params)?.get("thread").and_then(Value::as_object)?;
                    CodexEventKind::RootThread { thread_id: req_str(thread, "id").filter(|id| id_text(id))? }
                }
                _ => return None,
            };
            Some(CodexEvent { generation, kind })
        }
        "notice" => {
            let map = exact(&value, &["type", "code", "generation", "message"])?;
            let code = match map.get("code")?.as_str()? {
                "stall" => StallCode::Stall,
                "stallAbort" => StallCode::StallAbort,
                "stallCleared" => StallCode::StallCleared,
                _ => return None,
            };
            let message = clip(map.get("message")?.as_str()?);
            Some(CodexEvent { generation: generation(map)?, kind: CodexEventKind::Notice { code, message } })
        }
        "error" => {
            let map = exact(&value, &["type", "generation", "code"])?;
            let code = map.get("code")?.as_str()?;
            CODEX_ERROR_CODES.contains(&code).then_some(())?;
            Some(CodexEvent { generation: generation(map)?, kind: CodexEventKind::Error { code: code.to_owned() } })
        }
        "authExpired" => {
            let map = exact(&value, &["type", "generation", "code", "message"])?;
            (map.get("code")?.as_str()? == "codex_auth_expired").then_some(())?;
            let message = clip(map.get("message")?.as_str()?);
            Some(CodexEvent { generation: generation(map)?, kind: CodexEventKind::AuthExpired { message } })
        }
        "discarded" => {
            let map = exact(&value, &["type", "generation"])?;
            Some(CodexEvent { generation: generation(map)?, kind: CodexEventKind::Discarded })
        }
        _ => None,
    }
}

fn request_event(value: &Value) -> Option<CodexEvent> {
    let map = exact(
        value,
        &[
            "type",
            "sessionId",
            "rootThreadId",
            "key",
            "method",
            "params",
            "knownThread",
            "choices",
            "form",
            "boundItem",
            "deadlineMs",
        ],
    )?;
    let key = key_of(map.get("key")?)?;
    let session_id = req_str(map, "sessionId").filter(|id| id_text(id))?;
    let root_thread_id = match map.get("rootThreadId")? {
        Value::Null => None,
        Value::String(id) if id_text(id) => Some(id.clone()),
        _ => return None,
    };
    let method = map.get("method")?.as_str()?;
    if !REQUESTS.contains(&method) {
        return None;
    }
    let params = map.get("params")?;
    let known_thread = map.get("knownThread")?.as_bool()?;
    let form = map.get("form")?.as_bool()?;
    let read: Option<Vec<(CodexChoice, bool)>> = map.get("choices")?.as_array()?.iter().map(choice).collect();
    let read = read?;
    // Contract v1.1 §3: `requestUserInput` is `choices:[]`, `form:true` (index 0 is the submit marker).
    if method == INPUT && (!read.is_empty() || !form) {
        return None;
    }
    // A label outside what the engine writes makes this one request unreadable (Close only;
    // the engine declines it), never the whole connection.
    let readable = read.iter().all(|(_, ok)| *ok);
    let choices: Vec<CodexChoice> = read.into_iter().map(|(c, _)| c).collect();
    let bound_item = match map.get("boundItem")? {
        Value::Null => None,
        item => Some(item_of(item).unwrap_or_else(|| unreadable_item(Some(item)))),
    };
    let deadline_ms = map.get("deadlineMs")?.as_u64()?;
    let p = params.as_object();
    let text = |key: &str| p.and_then(|p| p.get(key)).and_then(Value::as_str).map(str::to_owned);
    let request = CodexRequest {
        native_params: rf_code_state::NativeText::new(serde_json::to_string(value).ok()?),
        key,
        session_id,
        root_thread_id,
        method: method.to_owned(),
        thread_id: text("threadId"),
        turn_id: text("turnId"),
        item_id: text("itemId"),
        known_thread,
        choices,
        form,
        bound_item,
        deadline_ms,
        ask: if readable {
            ask_of(method, params, form)
        } else {
            CodexAsk::Unsupported(format!("unreadable {method}"))
        },
    };
    let generation = request.key.generation;
    Some(CodexEvent { generation, kind: CodexEventKind::Request(Box::new(request)) })
}

/// `{label, response}`, and whether RF Code can show the label. The engine (f1795b3
/// `approval.rs`) writes non-empty labels without CR/LF and with no byte limit of their own
/// beyond the 1 MiB line: other control characters are shown as spaces and long labels are
/// clipped for display only (the answer is the index). An empty label or one with a line break
/// is not one the engine writes: the request is unreadable, the connection stays.
fn choice(value: &Value) -> Option<(CodexChoice, bool)> {
    let map = exact(value, &["label", "response"])?;
    let label = map.get("label")?.as_str()?;
    let readable = !label.is_empty() && !label.contains(['\r', '\n']);
    let shown = clip(&label.replace(|c: char| c.is_control(), " "));
    let response = map.get("response")?;
    let action = response.get("action").and_then(Value::as_str).map(str::to_owned);
    Some((CodexChoice { label: shown, response: clip(&response.to_string()), action }, readable))
}

// ── questions (display only) ────────────────────────────────────────────────────────────────

fn ask_of(method: &str, params: &Value, form: bool) -> CodexAsk {
    let read = match method {
        "item/commandExecution/requestApproval" => command_ask(params).map(CodexAsk::Command),
        "item/fileChange/requestApproval" => file_ask(params).map(CodexAsk::File),
        "item/permissions/requestApproval" => permissions_ask(params).map(CodexAsk::Permissions),
        "mcpServer/elicitation/request" => mcp_ask(params, form).map(CodexAsk::Mcp),
        "item/tool/requestUserInput" => user_input(params).map(CodexAsk::UserInput),
        _ => return CodexAsk::Unsupported(method.to_owned()),
    };
    read.unwrap_or_else(|| CodexAsk::Unsupported(format!("unreadable {method}")))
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

/// Every question names its thread; its turn and item may be absent or `null` (pin).
fn ids_ok(map: &Map<String, Value>) -> bool {
    map.get("threadId").is_some_and(Value::is_string)
        && opt_str(map, "turnId").is_ok()
        && opt_str(map, "itemId").is_ok()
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
    Some(CommandAsk {
        kind,
        command: opt_str(map, "command").ok()?,
        cwd: opt_str(map, "cwd").ok()?,
        reason: opt_str(map, "reason").ok()?,
        network,
        additional_permissions,
    })
}

fn file_ask(params: &Value) -> Option<FileAsk> {
    let map = obj(params)?;
    if !ids_ok(map) {
        return None;
    }
    Some(FileAsk { reason: opt_str(map, "reason").ok()?, grant_root: opt_str(map, "grantRoot").ok()? })
}

fn permissions_ask(params: &Value) -> Option<PermissionsAsk> {
    let map = obj(params)?;
    if !ids_ok(map) {
        return None;
    }
    Some(PermissionsAsk {
        reason: opt_str(map, "reason").ok()?,
        cwd: opt_str(map, "cwd").ok()?,
        summary: permission_summary(map.get("permissions")?)?,
    })
}

/// The engine's `form` flag decides: a URL asks to open a page, a form with fields takes
/// content, anything else is an approval.
fn mcp_ask(params: &Value, form: bool) -> Option<McpAsk> {
    let map = obj(params)?;
    if !map.get("threadId").is_some_and(Value::is_string) {
        return None;
    }
    let server = req_str(map, "serverName")?;
    let message = req_str(map, "message")?;
    let mode = match (req_str(map, "mode")?.as_str(), form) {
        ("url", false) => {
            let url = req_str(map, "url").filter(|u| !u.chars().any(char::is_control))?;
            let host = url_host(&url)?;
            McpMode::Url { url, host }
        }
        ("url", true) => return None,
        (_, true) => McpMode::Form { fields: form_fields(map.get("requestedSchema")?)? },
        (_, false) => McpMode::Approval,
    };
    Some(McpAsk { server, message, mode })
}

/// `requestedSchema.properties` (name → `{type, title?}`) and `required`.
fn form_fields(schema: &Value) -> Option<Vec<CodexField>> {
    let schema = obj(schema)?;
    let required = paths(schema.get("required"))?;
    let properties = obj(schema.get("properties")?)?;
    if properties.is_empty() {
        return None;
    }
    properties
        .iter()
        .map(|(name, field)| {
            let field = obj(field)?;
            Some(CodexField {
                name: name.clone(),
                title: opt_str(field, "title").ok()?,
                kind: req_str(field, "type")?,
                required: required.contains(name),
                constraints: field_constraints(field)?,
            })
        })
        .collect()
}

fn field_constraints(field: &Map<String, Value>) -> Option<rf_code_state::FieldConstraints> {
    use rf_code_state::{FieldConstraints, FiniteNumber};
    let number = |name: &str| -> Option<Option<FiniteNumber>> {
        match field.get(name) {
            None | Some(Value::Null) => Some(None),
            Some(v) => Some(Some(FiniteNumber::new(v.as_f64()?)?)),
        }
    };
    let count = |name: &str| -> Option<Option<u64>> {
        match field.get(name) {
            None | Some(Value::Null) => Some(None),
            Some(v) => Some(Some(v.as_u64()?)),
        }
    };
    let option_source = if field.get("type")?.as_str()? == "array" { obj(field.get("items")?)? } else { field };
    let mut options = Vec::new();
    if let Some(values) = option_source.get("enum") {
        for (index, value) in values.as_array()?.iter().enumerate() {
            let title = option_source
                .get("enumNames")
                .and_then(Value::as_array)
                .and_then(|names| names.get(index))
                .and_then(Value::as_str)
                .map(str::to_owned);
            options.push((value.as_str()?.to_owned(), title));
        }
    } else if let Some(values) = option_source.get("oneOf").or_else(|| option_source.get("anyOf")) {
        for value in values.as_array()? {
            options.push((
                value.get("const")?.as_str()?.to_owned(),
                value.get("title").and_then(Value::as_str).map(str::to_owned),
            ));
        }
    }
    if options.len() > 32 {
        return None;
    }
    Some(FieldConstraints {
        description: opt_str(field, "description").ok()?,
        format: opt_str(field, "format").ok()?,
        pattern: opt_str(field, "pattern").ok()?,
        minimum: number("minimum")?,
        maximum: number("maximum")?,
        min_length: count("minLength")?,
        max_length: count("maxLength")?,
        min_items: count("minItems")?,
        max_items: count("maxItems")?,
        options,
    })
}

/// `item/tool/requestUserInput {questions: [{id, header, question, isSecret?, options?}]}`.
fn user_input(params: &Value) -> Option<Vec<CodexQuestion>> {
    let map = obj(params)?;
    if !ids_ok(map) {
        return None;
    }
    let questions = map.get("questions")?.as_array()?;
    if questions.is_empty() {
        return None;
    }
    questions
        .iter()
        .map(|question| {
            let q = obj(question)?;
            let options = match q.get("options") {
                None | Some(Value::Null) => Vec::new(),
                Some(list) => {
                    let labels: Option<Vec<String>> =
                        list.as_array()?.iter().map(|o| obj(o).and_then(|o| req_str(o, "label"))).collect();
                    labels?
                }
            };
            let secret = match q.get("isSecret") {
                None | Some(Value::Null) => false,
                Some(flag) => flag.as_bool()?,
            };
            Some(CodexQuestion {
                id: req_str(q, "id")?,
                header: req_str(q, "header")?,
                question: req_str(q, "question")?,
                option_descriptions: q
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter().map(|v| v.get("description").and_then(Value::as_str).map(str::to_owned)).collect()
                    })
                    .unwrap_or_default(),
                other: match q.get("isOther") {
                    None | Some(Value::Null) => false,
                    Some(v) => v.as_bool()?,
                },
                options,
                secret,
            })
        })
        .collect()
}

// ── activity ────────────────────────────────────────────────────────────────────────────────

/// One public notification. `None`: not one of the 88 (a protocol violation). A known one whose
/// params RF Code cannot read is shown as unreadable.
fn notification(method: &str, params: &Value) -> Option<CodexEventKind> {
    if INTERNAL.contains(&method) || !NOTIFICATIONS.contains(&method) {
        return None;
    }
    let thread_id = params.get("threadId").and_then(Value::as_str).map(str::to_owned);
    Some(
        known_notification(method, params)
            .unwrap_or(CodexEventKind::Unreadable { method: method.to_owned(), thread_id }),
    )
}

fn known_notification(method: &str, params: &Value) -> Option<CodexEventKind> {
    let map = obj(params)?;
    let thread = || req_str(map, "threadId");
    Some(match method {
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
            };
            CodexEventKind::Item { thread_id: thread()?, item }
        }
        _ => CodexEventKind::Activity { thread_id: map.get("threadId").and_then(Value::as_str).map(str::to_owned) },
    })
}

// ── answers ─────────────────────────────────────────────────────────────────────────────────

/// `_rf/codex/respond {key, index, fields?}`; `fields` only when given.
pub(crate) fn respond_params(key: &CodexKey, index: usize, fields: Option<&CodexFields>) -> Value {
    let mut params = json!({"key": key_value(key), "index": index});
    if let Some(fields) = fields {
        params["fields"] = fields_value(fields);
    }
    params
}

/// `_rf/codex/dismiss {key}`.
pub(crate) fn dismiss_params(key: &CodexKey) -> Value {
    json!({"key": key_value(key)})
}

fn fields_value(fields: &CodexFields) -> Value {
    let mut map = Map::new();
    match fields {
        CodexFields::Answers(list) => {
            for (id, answers) in list {
                map.insert(id.clone(), json!({"answers": answers}));
            }
        }
        CodexFields::Content(list) => {
            for (name, value) in list {
                let value = match value {
                    CodexValue::Text(text) => json!(text),
                    CodexValue::Int(number) => json!(number),
                    CodexValue::Bool(flag) => json!(flag),
                    CodexValue::Number(number) => json!(number.value()),
                    CodexValue::Unsigned(number) => json!(number),
                    CodexValue::Strings(values) => json!(values),
                };
                map.insert(name.clone(), value);
            }
        }
    }
    Value::Object(map)
}

/// `{key, delivery: "queued"}`, strictly.
pub(crate) fn delivery_reply(result: &str) -> Option<ReplyBody> {
    if !unique_keys(result) {
        return None;
    }
    let value: Value = serde_json::from_str(result).ok()?;
    let map = exact(&value, &["key", "delivery"])?;
    (map.get("delivery")?.as_str()? == "queued").then_some(())?;
    Some(ReplyBody::CodexDelivery { key: key_of(map.get("key")?)? })
}

// ── items ───────────────────────────────────────────────────────────────────────────────────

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

fn unreadable_item(item: Option<&Value>) -> CodexItem {
    let kind = item.and_then(|i| i.get("type")).and_then(Value::as_str).unwrap_or("item");
    CodexItem {
        id: item.and_then(|i| i.get("id")).and_then(Value::as_str).unwrap_or("").to_owned(),
        kind: CodexItemKind::Shown,
        title: "Codex sent an item RF Code cannot show".into(),
        body: clip(kind),
        error: true,
    }
}

fn shown(id: String, title: String, body: String, error: bool) -> CodexItem {
    CodexItem { id, kind: CodexItemKind::Shown, title: clip(&title), body: clip(&body), error }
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
        "userMessage" => {
            CodexItem { id, kind: CodexItemKind::UserMessage, title: String::new(), body: String::new(), error: false }
        }
        "agentMessage" => CodexItem {
            id,
            kind: CodexItemKind::AgentMessage(req_str(map, "text")?),
            title: String::new(),
            body: String::new(),
            error: false,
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
            let mut item =
                shown(id, format!("Command ({word}): {command}"), body, failed || exit.is_some_and(|c| c != 0));
            if let Some(Value::Array(actions)) = map.get("commandActions") {
                let mut reads = Vec::new();
                for action in actions {
                    if action.get("type").and_then(Value::as_str) == Some("read") {
                        let action = obj(action)?;
                        reads.push(rf_code_state::CommandRead {
                            command: req_str(action, "command")?,
                            name: req_str(action, "name")?,
                            path: opt_str(action, "path").ok()?,
                        });
                    }
                }
                if !reads.is_empty() {
                    item.kind = CodexItemKind::CommandReads(reads);
                }
            }
            item
        }
        "fileChange" => {
            let (word, failed) = status_word(&req_str(map, "status")?);
            let mut body = String::new();
            for change in map.get("changes")?.as_array()? {
                let change = obj(change)?;
                let what = obj(change.get("kind")?)?.get("type")?.as_str()?;
                body.push_str(&format!("{} ({what})\n{}\n", req_str(change, "path")?, req_str(change, "diff")?));
            }
            shown(id, format!("File changes ({word})"), body, failed)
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
            shown(id, title, body, failed)
        }
        "collabAgentToolCall" => {
            let (word, failed) = status_word(&req_str(map, "status")?);
            let receivers = paths(map.get("receiverThreadIds"))?;
            let mut body = opt_str(map, "prompt").ok()?.unwrap_or_default();
            if !receivers.is_empty() {
                body.push_str(&format!("\nSubtasks: {}", receivers.join(", ")));
            }
            let title = format!("Subtask tool ({word}): {}", req_str(map, "tool")?);
            shown(id, title, body, failed)
        }
        "subAgentActivity" => {
            let thread = req_str(map, "agentThreadId")?;
            let title = format!("Subtask {}: {}", req_str(map, "kind")?, req_str(map, "agentPath")?);
            shown(id, title, format!("Thread {thread}"), false)
        }
        "plan" => shown(id, "Plan".into(), req_str(map, "text")?, false),
        "reasoning" => {
            let summary = paths(map.get("summary"))?;
            shown(id, "Reasoning".into(), summary.join("\n"), false)
        }
        "contextCompaction" => shown(id, "Codex compacted the conversation".into(), String::new(), false),
        // Pinned types RF Code does not show yet: an error note, never silence.
        other => shown(id, "RF Code does not show this Codex item yet".into(), other.to_owned(), true),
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
    let id = |key: &CodexKey| match &key.id {
        RequestId::Str(text) => text.len(),
        RequestId::Int(_) => 0,
    };
    let item = |item: &CodexItem| {
        let text = match &item.kind {
            CodexItemKind::AgentMessage(text) => text.len(),
            CodexItemKind::CommandReads(reads) => reads
                .iter()
                .map(|r| {
                    std::mem::size_of::<rf_code_state::CommandRead>() + r.command.len() + r.name.len() + opt(&r.path)
                })
                .sum(),
            _ => 0,
        };
        item.id.len() + item.title.len() + item.body.len() + text
    };
    match &event.kind {
        CodexEventKind::Request(request) => {
            std::mem::size_of::<CodexRequest>()
                + request.native_params.as_str().len()
                + id(&request.key)
                + request.session_id.len()
                + opt(&request.root_thread_id)
                + request.method.len()
                + opt(&request.thread_id)
                + opt(&request.turn_id)
                + opt(&request.item_id)
                + request.choices.iter().map(|c| c.label.len() + c.response.len() + opt(&c.action) + 64).sum::<usize>()
                + request.bound_item.as_ref().map_or(0, item)
                + ask_bytes(&request.ask)
        }
        CodexEventKind::Closed { key, message, .. } => id(key) + opt(message),
        CodexEventKind::RootThread { thread_id } => thread_id.len(),
        CodexEventKind::AgentDelta { thread_id, item_id, delta } => thread_id.len() + item_id.len() + delta.len(),
        CodexEventKind::Item { thread_id, item: shown } => thread_id.len() + item(shown),
        CodexEventKind::Activity { thread_id } => opt(thread_id),
        CodexEventKind::Bound { session_id } => session_id.len(),
        CodexEventKind::Unreadable { method, thread_id } => method.len() + opt(thread_id),
        CodexEventKind::Notice { message, .. } | CodexEventKind::AuthExpired { message } => message.len(),
        CodexEventKind::Error { code } => code.len(),
        CodexEventKind::Discarded => 0,
    }
}

fn ask_bytes(ask: &CodexAsk) -> usize {
    let opt = |text: &Option<String>| text.as_deref().map_or(0, str::len);
    match ask {
        CodexAsk::Command(c) => {
            opt(&c.command)
                + opt(&c.cwd)
                + opt(&c.reason)
                + c.network.as_ref().map_or(0, |(h, p)| h.len() + p.len())
                + opt(&c.additional_permissions)
        }
        CodexAsk::File(f) => opt(&f.reason) + opt(&f.grant_root),
        CodexAsk::Permissions(p) => opt(&p.reason) + opt(&p.cwd) + p.summary.len(),
        CodexAsk::Mcp(m) => {
            m.server.len()
                + m.message.len()
                + match &m.mode {
                    McpMode::Url { url, host } => url.len() + host.len(),
                    McpMode::Approval => 0,
                    McpMode::Form { fields } => fields
                        .iter()
                        .map(|f| {
                            let c = &f.constraints;
                            f.name.len()
                                + opt(&f.title)
                                + f.kind.len()
                                + std::mem::size_of::<rf_code_state::CodexField>()
                                + opt(&c.description)
                                + opt(&c.format)
                                + opt(&c.pattern)
                                + c.options.iter().map(|(v, t)| v.len() + opt(t) + 64).sum::<usize>()
                        })
                        .sum(),
                }
        }
        CodexAsk::UserInput(questions) => questions
            .iter()
            .map(|q| {
                q.id.len()
                    + q.header.len()
                    + q.question.len()
                    + q.options.iter().map(|o| o.len() + 24).sum::<usize>()
                    + q.option_descriptions.iter().map(|d| opt(d) + 24).sum::<usize>()
            })
            .sum(),
        CodexAsk::Unsupported(what) => what.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(key: Value, method: &str, params: Value) -> Value {
        // Contract v1.1 §3: user input is `choices:[]`, `form:true`.
        let input = method == INPUT;
        let choices = if input {
            json!([])
        } else {
            json!([{"label": "Yes, proceed", "response": {"decision": "accept"}},
                   {"label": "No, and tell Codex what to do differently", "response": {"decision": "decline"}}])
        };
        json!({"type": "request", "sessionId": "s1", "rootThreadId": "thr_root", "key": key, "method": method,
            "params": params, "knownThread": true, "choices": choices,
            "form": input, "boundItem": null, "deadlineMs": 60000})
    }

    fn cmd(extra: Value) -> Value {
        let mut base = json!({"threadId": "thr_root", "turnId": "t1", "itemId": "i1", "startedAtMs": 1,
            "environmentId": "e"});
        for (k, v) in extra.as_object().unwrap() {
            base[k] = v.clone();
        }
        base
    }

    fn read(value: &Value) -> Option<CodexEvent> {
        event(Some(&value.to_string()))
    }

    fn req(value: &Value) -> CodexRequest {
        let CodexEventKind::Request(request) = read(value).expect("event").kind else { panic!("not a request") };
        *request
    }

    fn key_json(generation: Value, id: Value) -> Value {
        json!({"generation": generation, "id": id})
    }

    fn ask(method: &str, params: Value, form: bool) -> CodexAsk {
        let mut value = request(key_json(json!(1), json!(7)), method, params);
        value["form"] = json!(form);
        req(&value).ask
    }

    #[test]
    fn c2_keys_are_lossless() {
        let key = |generation: Value, id: Value| {
            read(&request(key_json(generation, id), "item/fileChange/requestApproval", cmd(json!({})))).map(|e| match e
                .kind
            {
                CodexEventKind::Request(r) => r.key,
                _ => panic!(),
            })
        };
        let int = key(json!(3), json!(7)).unwrap();
        let text = key(json!(3), json!("7")).unwrap();
        assert_eq!(int.id, RequestId::Int(7));
        assert_eq!(text.id, RequestId::Str("7".into()));
        assert_ne!(int, text, "7 and \"7\" are different keys");
        assert_eq!(key(json!(1), json!(i64::MIN)).unwrap().id, RequestId::Int(i64::MIN));
        assert_eq!(key(json!(1), json!(i64::MAX)).unwrap().id, RequestId::Int(i64::MAX));
        assert_eq!(key(json!(u64::MAX), json!(1)).unwrap().generation, u64::MAX);
        // Round trip: the same typed values go back, never rounded or re-typed.
        for k in [
            CodexKey { generation: u64::MAX, id: RequestId::Int(i64::MIN) },
            CodexKey { generation: 0, id: RequestId::Int(i64::MAX) },
            CodexKey { generation: 3, id: RequestId::Str("7".into()) },
        ] {
            let text = dismiss_params(&k).to_string();
            let back: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(key_of(&back["key"]), Some(k.clone()), "{text}");
        }
        assert_eq!(
            dismiss_params(&CodexKey { generation: u64::MAX, id: RequestId::Int(7) }).to_string(),
            r#"{"key":{"generation":18446744073709551615,"id":7}}"#
        );
        assert_eq!(
            dismiss_params(&CodexKey { generation: 1, id: RequestId::Str("7".into()) }).to_string(),
            r#"{"key":{"generation":1,"id":"7"}}"#
        );
        // Not ids: past i64, fractional (even 7.0), exponent, empty or long text, other types.
        let long = "x".repeat(257);
        for bad in [
            json!(9_223_372_036_854_775_808u64),
            json!(7.0),
            json!(7.5),
            json!(null),
            json!(true),
            json!([7]),
            json!({"id": 7}),
            json!(""),
            json!(long),
            json!("a\nb"),
        ] {
            assert!(key(json!(1), bad.clone()).is_none(), "{bad}");
        }
        assert!(key(json!(1), json!("x".repeat(256))).is_some());
        // Raw text forms serde_json would read as floats.
        let raw = request(key_json(json!(1), json!(7)), "item/fileChange/requestApproval", cmd(json!({}))).to_string();
        for id in ["1e3", "7.0", "-0.0"] {
            let text = raw.replacen(r#""id":7"#, &format!(r#""id":{id}"#), 1);
            assert!(event(Some(&text)).is_none(), "{id}");
        }
        // Bad generations: negative, fractional, text.
        for bad in [json!(-1), json!(1.5), json!("1")] {
            assert!(key(bad.clone(), json!(1)).is_none(), "{bad}");
        }
        // A key with an extra member.
        let extra =
            request(json!({"generation": 1, "id": 7, "x": 0}), "item/fileChange/requestApproval", cmd(json!({})));
        assert!(read(&extra).is_none());
    }

    #[test]
    fn c2_request_is_strict() {
        let good = request(key_json(json!(1), json!(7)), "item/fileChange/requestApproval", cmd(json!({})));
        let r = req(&good);
        assert_eq!(r.session_id, "s1");
        assert_eq!(r.root_thread_id.as_deref(), Some("thr_root"));
        assert_eq!(r.choices.len(), 2);
        assert_eq!(r.choices[0].label, "Yes, proceed");
        assert_eq!(r.choices[0].response, r#"{"decision":"accept"}"#);
        assert_eq!(r.deadline_ms, 60000);
        assert!(r.known_thread && !r.form);
        // Every key is required; nullable ones are sent as null.
        for missing in ["sessionId", "rootThreadId", "knownThread", "choices", "form", "boundItem", "deadlineMs"] {
            let mut value = good.clone();
            value.as_object_mut().unwrap().remove(missing);
            assert!(read(&value).is_none(), "{missing}");
        }
        let mut root_null = good.clone();
        root_null["rootThreadId"] = Value::Null;
        assert_eq!(req(&root_null).root_thread_id, None);
        let mut extra = good.clone();
        extra["x"] = json!(1);
        assert!(read(&extra).is_none());
        let mut unknown = good.clone();
        unknown["method"] = json!("made/up");
        assert!(read(&unknown).is_none());
        let mut bad_choice = good.clone();
        bad_choice["choices"] = json!([{"label": "Yes", "response": {}, "index": 0}]);
        assert!(read(&bad_choice).is_none());
        let mut deadline = good.clone();
        deadline["deadlineMs"] = json!(-1);
        assert!(read(&deadline).is_none());
        // Duplicate keys at any depth, also inside the pin params.
        let text = good.to_string();
        assert!(event(Some(&text.replacen(r#""form":false"#, r#""form":false,"form":true"#, 1))).is_none());
        assert!(
            event(Some(&text.replacen(r#""threadId":"thr_root""#, r#""threadId":"a","threadId":"b""#, 1))).is_none()
        );
        assert!(event(None).is_none());
        assert!(read(&json!({"type": "made/up", "generation": 1})).is_none());
        // The ten pinned names are requests; the five unsupported ones read as such.
        for method in REQUESTS {
            assert!(read(&request(key_json(json!(1), json!(1)), method, cmd(json!({})))).is_some(), "{method}");
        }
        for method in ["item/tool/call", "applyPatchApproval", "execCommandApproval", "attestation/generate"] {
            assert!(matches!(ask(method, cmd(json!({})), false), CodexAsk::Unsupported(_)), "{method}");
        }
    }

    #[test]
    fn c2_labels_follow_the_engine_and_never_drop_the_connection() {
        let with_label = |label: Value| {
            let mut value =
                request(key_json(json!(1), json!(7)), "item/commandExecution/requestApproval", cmd(json!({})));
            value["choices"][0]["label"] = label;
            value
        };
        // Long (the engine renders whole command prefixes) and with a tab: shown, answerable.
        let long = format!("Yes, and don't ask again for commands that start with `{}`", "x".repeat(300));
        let r = req(&with_label(json!(long)));
        assert!(matches!(r.ask, CodexAsk::Command(_)), "{:?}", r.ask);
        assert!(r.choices[0].label.starts_with("Yes, and don't ask again"));
        let r = req(&with_label(json!("Yes,\tproceed\u{1b}")));
        assert_eq!(r.choices[0].label, "Yes, proceed ");
        assert!(matches!(r.ask, CodexAsk::Command(_)));
        // Labels the engine never writes: this request only is unreadable (Close only).
        for odd in [json!(""), json!("a\nb"), json!("a\rb")] {
            let r = req(&with_label(odd.clone()));
            assert!(matches!(r.ask, CodexAsk::Unsupported(ref w) if w.starts_with("unreadable")), "{odd}");
            assert_eq!(r.choices.len(), 2);
        }
        // Not a string is a wrong shape.
        assert!(read(&with_label(json!(7))).is_none());
        assert!(read(&with_label(json!(null))).is_none());
    }

    #[test]
    fn c2_user_input_has_no_choices_and_is_a_form() {
        let good = request(key_json(json!(1), json!(7)), INPUT, cmd(json!({"questions": []})));
        assert!(read(&good).is_some());
        let mut with_choices = good.clone();
        with_choices["choices"] = json!([{"label": "Submit", "response": {"answers": {}}}]);
        assert!(read(&with_choices).is_none());
        let mut not_form = good.clone();
        not_form["form"] = json!(false);
        assert!(read(&not_form).is_none());
    }

    #[test]
    fn c2_asks_read_the_pin_fields() {
        let c = ask(
            "item/commandExecution/requestApproval",
            cmd(json!({"command": "ls", "cwd": "/w", "turnId": null,
                "networkApprovalContext": {"host": "a.example.com", "protocol": "https"}})),
            false,
        );
        let CodexAsk::Command(c) = c else { panic!("{c:?}") };
        assert_eq!(c.network, Some(("a.example.com".into(), "https".into())));
        let human = ask("item/commandExecution/requestApproval", cmd(json!({"kind": "humanCommand"})), false);
        assert!(matches!(human, CodexAsk::Command(CommandAsk { kind: CommandKind::HumanCommand, .. })));
        let bad = ask("item/commandExecution/requestApproval", cmd(json!({"kind": "robot"})), false);
        assert!(matches!(bad, CodexAsk::Unsupported(ref what) if what.starts_with("unreadable")));
        let p = ask(
            "item/permissions/requestApproval",
            cmd(json!({"permissions": {"network": {"enabled": true}, "fileSystem": {"read": ["/a"]}}})),
            false,
        );
        let CodexAsk::Permissions(p) = p else { panic!() };
        assert!(p.summary.contains("Network access") && p.summary.contains("Read /a"));
        let questions = ask(
            "item/tool/requestUserInput",
            cmd(json!({"questions": [{"id": "q1", "header": "Pick", "question": "Which?", "isOther": false,
                "isSecret": true, "options": [{"label": "A", "description": "a"}]}]})),
            true,
        );
        let CodexAsk::UserInput(questions) = questions else { panic!() };
        assert_eq!(questions[0].id, "q1");
        assert_eq!(questions[0].options, vec!["A".to_owned()]);
        assert!(questions[0].secret);
    }

    #[test]
    fn c2_mcp_modes_follow_the_form_flag() {
        let base = json!({"threadId": "thr_root", "turnId": "t", "serverName": "srv", "mode": "form",
            "message": "Run tool?", "requestedSchema": {"type": "object", "properties": {}}});
        let CodexAsk::Mcp(m) = ask("mcpServer/elicitation/request", base.clone(), false) else { panic!() };
        assert_eq!(m.mode, McpMode::Approval);
        let mut form = base.clone();
        form["requestedSchema"] = json!({"type": "object", "required": ["name"],
            "properties": {"name": {"type": "string", "title": "Name"}, "age": {"type": "integer"}}});
        let CodexAsk::Mcp(m) = ask("mcpServer/elicitation/request", form, true) else { panic!() };
        let McpMode::Form { fields } = m.mode else { panic!() };
        assert_eq!(fields.len(), 2);
        assert!(fields.iter().any(|f| f.name == "name" && f.required && f.title.as_deref() == Some("Name")));
        assert!(fields.iter().any(|f| f.name == "age" && !f.required && f.kind == "integer"));
        let url = json!({"threadId": "thr_root", "turnId": "t", "serverName": "srv", "mode": "url",
            "message": "Sign in", "url": "https://login.example.com:8443/a?b=c", "elicitationId": "e"});
        let CodexAsk::Mcp(m) = ask("mcpServer/elicitation/request", url.clone(), false) else { panic!() };
        assert!(matches!(m.mode, McpMode::Url { ref host, .. } if host == "login.example.com"));
        assert!(matches!(ask("mcpServer/elicitation/request", url, true), CodexAsk::Unsupported(_)));
    }

    #[test]
    fn c2_closed_and_engine_events_are_strict() {
        let closed = json!({"type": "closed", "key": {"generation": 3, "id": "q-7"}, "reason": "timeout",
            "message": "No answer in 60 seconds: declined", "delivery": "queued"});
        let e = read(&closed).unwrap();
        assert_eq!(e.generation, 3);
        assert!(matches!(
            e.kind,
            CodexEventKind::Closed { reason: CloseReason::Timeout, delivery: Delivery::Queued, .. }
        ));
        let mut not_attempted = closed.clone();
        not_attempted["delivery"] = json!("notAttempted");
        assert!(read(&not_attempted).is_none());
        let mut bad_reason = closed.clone();
        bad_reason["reason"] = json!("No answer in 60 seconds");
        assert!(read(&bad_reason).is_none());
        let mut no_message = closed.clone();
        no_message.as_object_mut().unwrap().remove("message");
        assert!(read(&no_message).is_none());
        let notice = |code: &str| read(&json!({"type": "notice", "code": code, "generation": 2, "message": ""}));
        assert!(matches!(
            notice("stallCleared").unwrap().kind,
            CodexEventKind::Notice { code: StallCode::StallCleared, .. }
        ));
        assert!(notice("stalled").is_none());
        assert!(read(&json!({"type": "error", "generation": 2, "code": "codex_stale"})).is_some());
        assert!(read(&json!({"type": "error", "generation": 2, "code": "boom"})).is_none());
        let auth = json!({"type": "authExpired", "generation": 2, "code": "codex_auth_expired", "message": "m"});
        assert!(matches!(read(&auth).unwrap().kind, CodexEventKind::AuthExpired { .. }));
        assert!(read(&json!({"type": "authExpired", "generation": 2, "code": "x", "message": "m"})).is_none());
        assert_eq!(read(&json!({"type": "discarded", "generation": 9})).unwrap().kind, CodexEventKind::Discarded);
        assert!(read(&json!({"type": "discarded", "generation": 9, "x": 1})).is_none());
    }

    fn activity(method: &str, params: Value) -> Option<CodexEventKind> {
        read(&json!({"type": "activity", "origin": "notification", "generation": 1, "method": method,
            "params": params}))
        .map(|e| e.kind)
    }

    #[test]
    fn c2_activity_maps_the_public_notifications() {
        assert_eq!(NOTIFICATIONS.iter().filter(|n| !INTERNAL.contains(n)).count(), 88);
        assert_eq!(
            activity("turn/started", json!({"threadId": "c1"})),
            Some(CodexEventKind::Activity { thread_id: Some("c1".into()) })
        );
        for internal in INTERNAL {
            assert!(activity(internal, json!({})).is_none(), "{internal}");
        }
        assert!(activity("made/up", json!({})).is_none());
        assert!(matches!(
            activity("item/agentMessage/delta", json!({"threadId": 1})),
            Some(CodexEventKind::Unreadable { .. })
        ));
        let Some(CodexEventKind::Item { item, .. }) = activity(
            "error",
            json!({"threadId": "thr_root", "turnId": "t", "willRetry": true, "error": {"message": "boom"}}),
        ) else {
            panic!()
        };
        assert!(item.error && item.body == "boom");
        let root = json!({"type": "activity", "origin": "response", "generation": 1, "method": "thread/start",
            "params": {"thread": {"id": "thr_root", "preview": ""}, "model": "m"}});
        assert_eq!(read(&root).unwrap().kind, CodexEventKind::RootThread { thread_id: "thr_root".into() });
        let mut other = root.clone();
        other["method"] = json!("turn/start");
        assert!(read(&other).is_none());
        let mut origin = root.clone();
        origin["origin"] = json!("request");
        assert!(read(&origin).is_none());
    }

    #[test]
    fn c2_answers_carry_only_key_index_fields() {
        let key = CodexKey { generation: 3, id: RequestId::Str("q-7".into()) };
        assert_eq!(respond_params(&key, 0, None), json!({"key": {"generation": 3, "id": "q-7"}, "index": 0}));
        let answers = CodexFields::Answers(vec![("q1".into(), vec!["yes".into()])]);
        assert_eq!(respond_params(&key, 0, Some(&answers))["fields"], json!({"q1": {"answers": ["yes"]}}));
        let content = CodexFields::Content(vec![
            ("name".into(), CodexValue::Text("Ann".into())),
            ("age".into(), CodexValue::Int(i64::MAX)),
            ("ok".into(), CodexValue::Bool(true)),
        ]);
        let text = respond_params(&key, 0, Some(&content)).to_string();
        assert!(text.contains(r#""age":9223372036854775807"#), "{text}");
        assert_eq!(dismiss_params(&key), json!({"key": {"generation": 3, "id": "q-7"}}));
        // Debug never shows typed values.
        assert!(!format!("{content:?}").contains("Ann"));
        assert!(matches!(
            delivery_reply(r#"{"key":{"generation":3,"id":"q-7"},"delivery":"queued"}"#),
            Some(ReplyBody::CodexDelivery { key: k }) if k == key
        ));
        for bad in [
            r#"{"key":{"generation":3,"id":"q-7"},"delivery":"written"}"#,
            r#"{"key":{"generation":3,"id":"q-7"}}"#,
            r#"{"key":{"generation":3,"id":"q-7"},"delivery":"queued","x":1}"#,
            r#"{"key":{"generation":3,"id":"q-7"},"delivery":"queued","delivery":"queued"}"#,
            r#"{"key":{"generation":3,"id":7.0},"delivery":"queued"}"#,
        ] {
            assert!(delivery_reply(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn c2_items_are_shown_or_flagged() {
        let item = |value: Value| {
            let Some(CodexEventKind::Item { item, .. }) =
                activity("item/completed", json!({"threadId": "thr_root", "turnId": "t", "item": value}))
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
        assert!(collab.body.contains("c1, c2"));
        let mcp = item(json!({"type": "mcpToolCall", "id": "m", "server": "srv", "tool": "t", "status": "failed",
            "result": null, "error": {"message": "nope"}}));
        assert!(mcp.error && mcp.body == "nope");
        let other = item(json!({"type": "imageView", "id": "v"}));
        assert!(other.error && other.body == "imageView");
        assert!(item(json!({"type": "commandExecution", "id": "b"})).error);
        assert_eq!(
            item(json!({"type": "agentMessage", "id": "a", "text": "hi"})).kind,
            CodexItemKind::AgentMessage("hi".into())
        );
        let mut bound = request(key_json(json!(1), json!(7)), "item/fileChange/requestApproval", cmd(json!({})));
        bound["boundItem"] = json!({"type": "fileChange", "id": "i1", "status": "inProgress",
            "changes": [{"path": "/w/a", "kind": {"type": "update"}, "diff": "-a\n+b"}]});
        assert!(req(&bound).bound_item.unwrap().body.contains("+b"));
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

#[cfg(test)]
mod g5_native_data_tests {
    use super::*;
    #[test]
    fn schema_constraints_and_read_structure_are_preserved() {
        let fields=form_fields(&json!({"type":"object","required":["n"],"properties":{"n":{"type":"number","minimum":1.5,"maximum":9.5},"s":{"type":"string","minLength":1,"maxLength":9,"pattern":"^[a-z]+$","enum":["a","b"]},"a":{"type":"array","minItems":1,"maxItems":2,"items":{"type":"string","enum":["a","b"],"enumNames":["A","B"]}}}})).unwrap();
        let n = fields.iter().find(|f| f.name == "n").unwrap();
        assert!(n.required);
        assert_eq!(n.constraints.minimum.unwrap().value(), 1.5);
        assert_eq!(n.constraints.maximum.unwrap().value(), 9.5);
        let s = fields.iter().find(|f| f.name == "s").unwrap();
        assert_eq!(s.constraints.pattern.as_deref(), Some("^[a-z]+$"));
        assert_eq!(s.constraints.min_length, Some(1));
        assert_eq!(s.constraints.max_length, Some(9));
        assert_eq!(s.constraints.options.len(), 2);
        let a = fields.iter().find(|f| f.name == "a").unwrap();
        assert_eq!(a.constraints.min_items, Some(1));
        assert_eq!(a.constraints.max_items, Some(2));
        assert_eq!(a.constraints.options[0].1.as_deref(), Some("A"));
        let item=item_of(&json!({"type":"commandExecution","id":"i","status":"completed","command":"read","aggregatedOutput":"","exitCode":0,"commandActions":[{"type":"read","command":"cat x","name":"x","path":"/Users/synthetic/x"}]})).unwrap();
        let CodexItemKind::CommandReads(reads) = item.kind else { panic!("read structure missing") };
        assert_eq!(reads[0].command, "cat x");
        assert_eq!(reads[0].name, "x");
        assert_eq!(reads[0].path.as_deref(), Some("/Users/synthetic/x"));
    }
    #[test]
    fn numeric_and_enum_array_fields_keep_wire_types() {
        use rf_code_state::{CodexValue, FiniteNumber};
        let fields = CodexFields::Content(vec![
            ("n".into(), CodexValue::Number(FiniteNumber::new(1.5).unwrap())),
            ("a".into(), CodexValue::Strings(vec!["a".into()])),
            ("u".into(), CodexValue::Unsigned(u64::MAX)),
        ]);
        assert_eq!(fields_value(&fields), json!({"n":1.5,"a":["a"],"u":u64::MAX}));
    }
    #[test]
    fn retained_native_data_are_charged_to_the_event_budget() {
        let raw = json!({"type":"request","sessionId":"s","rootThreadId":null,
            "key":{"generation":1,"id":1},"method":"item/commandExecution/requestApproval",
            "params":{"threadId":"t","command":"echo safe"},"knownThread":true,
            "choices":[{"label":"x".repeat(9000),"response":{"decision":"accept"}}],
            "form":false,"boundItem":null,"deadlineMs":60000});
        let mut event = request_event(&raw).unwrap();
        let before = event_bytes(&event);
        let CodexEventKind::Request(r) = &mut event.kind else { panic!() };
        assert!(r.native_params.as_str().contains(&"x".repeat(9000)));
        let original = r.native_params.as_str().len();
        r.native_params = Default::default();
        assert_eq!(before - event_bytes(&event), original);
        let fields = form_fields(
            &json!({"properties":{"a":{"type":"string","pattern":"p".repeat(5000),"enum":["a".repeat(6000)]}}}),
        )
        .unwrap();
        assert!(
            ask_bytes(&CodexAsk::Mcp(McpAsk {
                server: "s".into(),
                message: "m".into(),
                mode: McpMode::Form { fields }
            })) >= 11000
        );
        let item=item_of(&json!({"type":"commandExecution","id":"i","status":"completed","command":"cat a","aggregatedOutput":"","exitCode":0,"commandActions":[{"type":"read","command":"x".repeat(6000),"name":"n","path":"/synthetic"}]})).unwrap();
        let mut event = CodexEvent { generation: 1, kind: CodexEventKind::Item { thread_id: "t".into(), item } };
        let before = event_bytes(&event);
        let CodexEventKind::Item { item, .. } = &mut event.kind else { panic!() };
        item.kind = CodexItemKind::Shown;
        assert!(before - event_bytes(&event) >= 6000);
    }
}
