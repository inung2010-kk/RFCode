//! Source-derived draft-07 subset, without code generation or external crates.
//! The canonical experimental runtime digest is deliberately NOT inferred from these fixtures.
use serde_json::Value;
use std::sync::OnceLock;

pub enum Document {
    Requests,
    Notifications,
    Client,
    CommandReply,
    FileReply,
    PermissionsReply,
    McpReply,
    InputReply,
    InitializeReply,
    ThreadReply,
    TurnReply,
}
impl Document {
    fn bytes(&self) -> &'static str {
        match self {
            Self::Requests => include_str!("fixtures/ServerRequest.json"),
            Self::Notifications => include_str!("fixtures/ServerNotification.json"),
            Self::Client => include_str!("fixtures/ClientRequest.json"),
            Self::CommandReply => include_str!("fixtures/CommandExecutionRequestApprovalResponse.json"),
            Self::FileReply => include_str!("fixtures/FileChangeRequestApprovalResponse.json"),
            Self::PermissionsReply => include_str!("fixtures/PermissionsRequestApprovalResponse.json"),
            Self::McpReply => include_str!("fixtures/McpServerElicitationRequestResponse.json"),
            Self::InputReply => include_str!("fixtures/ToolRequestUserInputResponse.json"),
            Self::InitializeReply => include_str!("fixtures/InitializeResponse.json"),
            Self::ThreadReply => include_str!("fixtures/ThreadStartResponse.json"),
            Self::TurnReply => include_str!("fixtures/TurnStartResponse.json"),
        }
    }
    fn index(&self) -> usize {
        match self {
            Self::Requests => 0,
            Self::Notifications => 1,
            Self::Client => 2,
            Self::CommandReply => 3,
            Self::FileReply => 4,
            Self::PermissionsReply => 5,
            Self::McpReply => 6,
            Self::InputReply => 7,
            Self::InitializeReply => 8,
            Self::ThreadReply => 9,
            Self::TurnReply => 10,
        }
    }
    pub fn validate(&self, value: &Value) -> bool {
        static SCHEMAS: OnceLock<Vec<Value>> = OnceLock::new();
        let schemas = SCHEMAS.get_or_init(|| {
            [
                Self::Requests,
                Self::Notifications,
                Self::Client,
                Self::CommandReply,
                Self::FileReply,
                Self::PermissionsReply,
                Self::McpReply,
                Self::InputReply,
                Self::InitializeReply,
                Self::ThreadReply,
                Self::TurnReply,
            ]
            .iter()
            .map(|d| serde_json::from_str(d.bytes()).expect("checked-in schema"))
            .collect()
        });
        let schema = &schemas[self.index()];
        // Dispatch by method first. Do not validate a long payload against every unrelated method.
        let selected = value.get("method").and_then(Value::as_str).and_then(|m| {
            schema
                .get("oneOf")?
                .as_array()?
                .iter()
                .find(|s| s["properties"]["method"]["enum"].as_array().is_some_and(|e| e.iter().any(|v| v == m)))
        });
        let mut budget = 250_000;
        validate(schema, selected.unwrap_or(schema), value, 0, &mut budget)
    }
}

/// Also used for the MCP form schema supplied by the server (never executes it).
pub fn form(schema: &Value, value: &Value) -> bool {
    validate(schema, schema, value, 0, &mut 50_000)
}

fn validate(root: &Value, schema: &Value, value: &Value, depth: usize, budget: &mut usize) -> bool {
    if depth > 96 || *budget == 0 {
        return false;
    }
    *budget -= 1;
    if let Some(v) = schema.as_bool() {
        return v;
    }
    let Some(s) = schema.as_object() else {
        return false;
    };
    if let Some(r) = s.get("$ref") {
        let Some(r) = r.as_str().and_then(|s| s.strip_prefix('#')).and_then(|s| root.pointer(s)) else {
            return false;
        };
        return validate(root, r, value, depth + 1, budget);
    }
    if s.get("enum").is_some_and(|e| !e.as_array().is_some_and(|a| a.contains(value))) {
        return false;
    }
    if s.get("const").is_some_and(|v| v != value) {
        return false;
    }
    for (key, exact) in [("anyOf", false), ("oneOf", true), ("allOf", false)] {
        if let Some(branches) = s.get(key) {
            let Some(branches) = branches.as_array() else {
                return false;
            };
            let count = branches
                .iter()
                .filter(|b| {
                    // Flattened tagged unions have shared context outside oneOf. Include those
                    // properties in each branch before strict unknown-field validation.
                    if let Some(common) = s.get("properties").and_then(Value::as_object).filter(|p| !p.is_empty()) {
                        let mut branch = (*b).clone();
                        if branch.get("properties").is_some() {
                            for (k, v) in common {
                                branch["properties"][k] = v.clone();
                            }
                        }
                        validate(root, &branch, value, depth + 1, budget)
                    } else {
                        validate(root, b, value, depth + 1, budget)
                    }
                })
                .count();
            if (key == "allOf" && count != branches.len()) || (key != "allOf" && (count == 0 || (exact && count != 1)))
            {
                return false;
            }
        }
    }
    if let Some(t) = s.get("type") {
        let matches = |t: &str| match t {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "null" => value.is_null(),
            "boolean" => value.is_boolean(),
            "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
            "number" => value.is_number(),
            _ => false,
        };
        if !t.as_str().is_some_and(matches)
            && !t.as_array().is_some_and(|ts| ts.iter().any(|t| t.as_str().is_some_and(matches)))
        {
            return false;
        }
    }
    if let Some(o) = value.as_object() {
        if let Some(req) = s.get("required").and_then(Value::as_array) {
            if req.iter().any(|k| !k.as_str().is_some_and(|k| o.contains_key(k))) {
                return false;
            }
        }
        let props = s.get("properties").and_then(Value::as_object);
        for (k, v) in o {
            if let Some(prop) = props.and_then(|p| p.get(k)) {
                if !validate(root, prop, v, depth + 1, budget) {
                    return false;
                }
            } else {
                match s.get("additionalProperties") {
                    Some(Value::Bool(false)) => return false,
                    Some(Value::Bool(true)) => {}
                    Some(other) => {
                        if !validate(root, other, v, depth + 1, budget) {
                            return false;
                        }
                    }
                    // Stronger wire compatibility: unknown fields in a declared record are rejected.
                    None if props.is_some_and(|p| !p.is_empty())
                        && !s.contains_key("oneOf")
                        && !s.contains_key("allOf") =>
                    {
                        return false
                    }
                    _ => {}
                }
            }
        }
    }
    if let Some(a) = value.as_array() {
        if s.get("minItems").and_then(Value::as_u64).is_some_and(|n| a.len() < n as usize)
            || s.get("maxItems").and_then(Value::as_u64).is_some_and(|n| a.len() > n as usize)
        {
            return false;
        }
        if let Some(items) = s.get("items") {
            if a.iter().any(|v| !validate(root, items, v, depth + 1, budget)) {
                return false;
            }
        }
    }
    if let Some(v) = value.as_str() {
        if s.get("minLength").and_then(Value::as_u64).is_some_and(|n| v.chars().count() < n as usize)
            || s.get("maxLength").and_then(Value::as_u64).is_some_and(|n| v.chars().count() > n as usize)
        {
            return false;
        }
        // MCP form validation supports declared formats explicitly; unsupported formats close it.
        if let Some(format) = s.get("format").and_then(Value::as_str) {
            if !matches!(format, "uri" | "uri-reference" | "email" | "date" | "date-time" | "password") {
                return false;
            }
        }
    }
    if let Some(v) = value.as_number() {
        if s.get("minimum").and_then(Value::as_number).is_some_and(|n| less(v, n))
            || s.get("maximum").and_then(Value::as_number).is_some_and(|n| less(n, v))
        {
            return false;
        }
    }
    // Unknown assertion keywords must never be silently accepted in a server-provided form.
    !s.keys().any(|k| {
        !matches!(
            k.as_str(),
            "$schema"
                | "$id"
                | "$ref"
                | "definitions"
                | "title"
                | "description"
                | "default"
                | "type"
                | "enum"
                | "const"
                | "properties"
                | "required"
                | "additionalProperties"
                | "items"
                | "minimum"
                | "maximum"
                | "minLength"
                | "maxLength"
                | "minItems"
                | "maxItems"
                | "format"
                | "anyOf"
                | "oneOf"
                | "allOf"
                | "enumNames"
                | "enumTitles"
        )
    })
}

// Compare exact integers before considering float rounding, as the pin TUI does. This avoids
// granting a form value one greater than a >2^53 maximum due to f64 precision loss.
fn less(left: &serde_json::Number, right: &serde_json::Number) -> bool {
    match (left.as_i128(), right.as_i128()) {
        (Some(a), Some(b)) => a < b,
        (Some(a), None) => right.as_f64().is_some_and(|b| b >= -(i128::MIN as f64) || a < (b.ceil() as i128)),
        (None, Some(b)) => left.as_f64().is_some_and(|a| a < (i128::MIN as f64) || (a.floor() as i128) < b),
        (None, None) => left.as_f64().zip(right.as_f64()).is_some_and(|(a, b)| a < b),
    }
}
