//! Pure TUI response mapping. UI selects an index, never supplies a substitute grant/amendment.
use super::{
    schema::{self, Document},
    Error,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const COMMAND: &str = "item/commandExecution/requestApproval";
pub const FILE: &str = "item/fileChange/requestApproval";
pub const PERMISSIONS: &str = "item/permissions/requestApproval";
pub const MCP: &str = "mcpServer/elicitation/request";
pub const INPUT: &str = "item/tool/requestUserInput";

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Choice {
    pub label: String,
    pub response: Value,
}
#[derive(Clone)]
pub struct Menu {
    pub choices: Vec<Choice>,
    pub form: bool,
}
fn choice(label: &str, response: Value) -> Choice {
    Choice { label: label.into(), response }
}
fn has(p: &Value, k: &str) -> bool {
    p.get(k).is_some_and(|v| !v.is_null())
}

pub fn menu(method: &str, p: &Value) -> Result<Menu, Error> {
    let choices = match method {
        COMMAND => command(p)?,
        FILE => vec![
            choice("Yes, proceed", json!({"decision":"accept"})),
            choice("Yes, and don't ask again for these files", json!({"decision":"acceptForSession"})),
            choice("No, and tell Codex what to do differently", json!({"decision":"cancel"})),
        ],
        PERMISSIONS => {
            let g = grant(&p["permissions"])?;
            vec![
                choice(
                    "Yes, grant these permissions for this turn",
                    json!({"permissions":g,"scope":"turn","strictAutoReview":false}),
                ),
                choice(
                    "Yes, grant for this turn with strict auto review",
                    json!({"permissions":g,"scope":"turn","strictAutoReview":true}),
                ),
                choice(
                    "Yes, grant these permissions for this session",
                    json!({"permissions":g,"scope":"session","strictAutoReview":false}),
                ),
                choice("No, continue without permissions", denial(method)),
            ]
        }
        MCP => {
            if p["mode"] == "openai/userVerification" {
                return Err(Error::Unsupported);
            }
            if p["mode"] == "url" {
                return Ok(Menu {
                    choices: vec![
                        choice("Continue", mcp("accept", None)),
                        choice("Deny", denial(MCP)),
                        choice("Cancel", mcp("cancel", None)),
                    ],
                    form: false,
                });
            }
            let s = &p["requestedSchema"];
            if !s.is_object() || s["type"] != "object" {
                return Err(Error::Unsupported);
            }
            let properties = s["properties"].as_object().ok_or(Error::Unsupported)?;
            if let Some(required) = s.get("required").filter(|v| !v.is_null()) {
                let required = required.as_array().ok_or(Error::Unsupported)?;
                if required.iter().any(|id| !id.as_str().is_some_and(|id| properties.contains_key(id))) {
                    return Err(Error::Unsupported);
                }
            }
            // Empty approval uses null on the wire, but the underlying empty object schema
            // must still be satisfiable and contain only supported assertions.
            if properties.is_empty() && !schema::form(s, &json!({})) {
                return Err(Error::Unsupported);
            }
            if !properties.is_empty() {
                return Ok(Menu {
                    choices: vec![
                        choice("Submit", mcp("accept", None)),
                        choice("Deny", denial(MCP)),
                        choice("Cancel", mcp("cancel", None)),
                    ],
                    form: true,
                });
            }
            let mut out = vec![choice("Allow", mcp("accept", None))];
            for (mode, label) in [("session", "Allow for this session"), ("always", "Always allow")] {
                let persist = &p["_meta"]["persist"];
                if persist == mode || persist.as_array().is_some_and(|v| v.iter().any(|x| x == mode)) {
                    out.push(choice(label, mcp("accept", Some(mode))));
                }
            }
            if p["_meta"]["codex_approval_kind"] != "mcp_tool_call" {
                out.push(choice("Deny", denial(MCP)));
            }
            out.push(choice("Cancel", mcp("cancel", None)));
            out
        }
        INPUT => return Ok(Menu { choices: vec![], form: true }),
        _ => return Err(Error::Unsupported),
    };
    Ok(Menu { choices, form: false })
}
fn command(p: &Value) -> Result<Vec<Choice>, Error> {
    let kind = p.get("kind").and_then(Value::as_str).unwrap_or("command");
    if !["command", "humanCommand", "writeStdin"].contains(&kind) {
        return Err(Error::Protocol);
    }
    let decisions = if let Some(v) = p.get("availableDecisions").filter(|v| !v.is_null()) {
        v.as_array().ok_or(Error::Protocol)?.clone()
    } else if kind == "humanCommand" {
        vec![json!("accept"), json!("cancel")]
    } else if has(p, "networkApprovalContext") {
        let mut d = vec![json!("accept"), json!("acceptForSession")];
        if let Some(n) =
            p["proposedNetworkPolicyAmendments"].as_array().and_then(|a| a.iter().find(|n| n["action"] == "allow"))
        {
            d.push(json!({"applyNetworkPolicyAmendment":{"network_policy_amendment":n}}));
        }
        d.push(json!("cancel"));
        d
    } else if has(p, "additionalPermissions") {
        vec![json!("accept"), json!("cancel")]
    } else {
        let mut d = vec![json!("accept")];
        if has(p, "proposedExecpolicyAmendment") {
            d.push(json!({"acceptWithExecpolicyAmendment":{"execpolicy_amendment":p["proposedExecpolicyAmendment"]}}));
        }
        d.push(json!("cancel"));
        d
    };
    let mut out = Vec::new();
    for d in decisions {
        if kind == "humanCommand" && ![json!("accept"), json!("decline"), json!("cancel")].contains(&d) {
            return Err(Error::Protocol);
        }
        let response = json!({"decision":d});
        if !Document::CommandReply.validate(&response) {
            return Err(Error::Protocol);
        }
        let label = match d.as_str() {
            Some("accept") => {
                if has(p, "networkApprovalContext") {
                    "Yes, just this once".into()
                } else {
                    "Yes, proceed".into()
                }
            }
            Some("acceptForSession") => {
                if has(p, "networkApprovalContext") {
                    "Yes, and allow this host for this conversation".into()
                } else if has(p, "additionalPermissions") {
                    "Yes, and allow these permissions for this session".into()
                } else {
                    "Yes, and don't ask again for this command in this session".into()
                }
            }
            Some("decline") => "No, continue without running it".into(),
            Some("cancel") => "No, and tell Codex what to do differently".into(),
            _ if d.get("acceptWithExecpolicyAmendment").is_some() => {
                let a = &d["acceptWithExecpolicyAmendment"]["execpolicy_amendment"];
                let args = a.as_array().ok_or(Error::Protocol)?;
                if args.iter().any(|a| a.as_str().is_none_or(|a| a.contains(['\r', '\n']))) {
                    continue;
                }
                format!("Yes, and don't ask again for commands that start with `{}`", render_prefix(args)?)
            }
            _ if d.get("applyNetworkPolicyAmendment").is_some() => {
                match d["applyNetworkPolicyAmendment"]["network_policy_amendment"]["action"].as_str() {
                    Some("allow") => "Yes, and allow this host in the future".into(),
                    Some("deny") => "No, and block this host in the future".into(),
                    _ => return Err(Error::Protocol),
                }
            }
            _ => return Err(Error::Protocol),
        };
        out.push(choice(&label, response));
    }
    Ok(out)
}
fn mcp(action: &str, persist: Option<&str>) -> Value {
    json!({"action":action,"content":null,"_meta":persist.map(|p|json!({"persist":p}))})
}
pub fn denial(method: &str) -> Value {
    match method {
        COMMAND | FILE => json!({"decision":"decline"}),
        PERMISSIONS => json!({"permissions":{},"scope":"turn","strictAutoReview":false}),
        MCP => mcp("decline", None),
        INPUT => json!({"answers":{}}),
        _ => Value::Null,
    }
}

/// pin API -> core -> API projection: entries take precedence over deprecated read/write.
/// No filesystem access; the path representation is kept opaque.
fn grant(p: &Value) -> Result<Value, Error> {
    let mut g = json!({});
    if let Some(n) = p.get("network").filter(|v| !v.is_null()) {
        g["network"] = n.clone();
    }
    if let Some(fs) = p.get("fileSystem").filter(|v| !v.is_null()) {
        let mut entries = match fs.get("entries").filter(|v| !v.is_null()) {
            Some(e) => e.as_array().ok_or(Error::Protocol)?.clone(),
            None => {
                let mut e = Vec::new();
                for (field, access) in [("read", "read"), ("write", "write")] {
                    if let Some(a) = fs[field].as_array() {
                        for path in a {
                            e.push(json!({"path":{"type":"path","path":path},"access":access}));
                        }
                    }
                }
                e
            }
        };
        // Verify schema path enum spelling against the pin fixture, including special paths.
        let mut f = json!({"read":null,"write":null,"entries":entries,"globScanMaxDepth":fs.get("globScanMaxDepth").cloned().unwrap_or(Value::Null)});
        let compatible = f["globScanMaxDepth"].is_null()
            && entries.iter().all(|e| {
                e["path"]["type"] == "path"
                    && e["path"]["path"].as_str().is_some_and(|s| s.starts_with('/'))
                    && ["read", "write"].contains(&e["access"].as_str().unwrap_or(""))
            });
        if compatible {
            for (field, access) in [("read", "read"), ("write", "write")] {
                let paths: Vec<_> =
                    entries.iter_mut().filter(|e| e["access"] == access).map(|e| e["path"]["path"].clone()).collect();
                if !paths.is_empty() {
                    f[field] = json!(paths);
                }
            }
        }
        g["fileSystem"] = f;
    }
    if !Document::PermissionsReply.validate(&json!({"permissions":g,"scope":"turn","strictAutoReview":false})) {
        return Err(Error::Protocol);
    }
    Ok(g)
}

pub fn input(method: &str, p: &Value, menu: &Menu, index: usize, fields: Option<Value>) -> Result<Value, Error> {
    if method == INPUT {
        if index != 0 {
            return Err(Error::InvalidChoice);
        }
        let answers = fields.ok_or(Error::InvalidChoice)?;
        let r = json!({"answers":answers});
        if !Document::InputReply.validate(&r) {
            return Err(Error::InvalidChoice);
        }
        let qs = p["questions"].as_array().ok_or(Error::Protocol)?;
        if !answers.as_object().is_some_and(|a| a.keys().all(|k| qs.iter().any(|q| q["id"] == k.as_str()))) {
            return Err(Error::InvalidChoice);
        }
        return Ok(r);
    }
    let mut r = menu.choices.get(index).ok_or(Error::InvalidChoice)?.response.clone();
    if menu.form && r["action"] == "accept" {
        let v = fields.ok_or(Error::InvalidChoice)?;
        if !schema::form(&p["requestedSchema"], &v) {
            return Err(Error::InvalidChoice);
        }
        r["content"] = v;
    } else if fields.is_some() {
        return Err(Error::InvalidChoice);
    }
    Ok(r)
}

// Same POSIX shlex presentation used by the pin TUI; never executed by RF.
fn render_prefix(args: &[Value]) -> Result<String, Error> {
    let args: Vec<&str> = args.iter().map(|v| v.as_str().ok_or(Error::Protocol)).collect::<Result<_, _>>()?;
    if args.len() == 3
        && ["bash", "sh", "zsh"].contains(&args[0].rsplit('/').next().unwrap_or(""))
        && ["-lc", "-c"].contains(&args[1])
    {
        return Ok(args[2].into());
    }
    Ok(args
        .iter()
        .map(|a| {
            if !a.is_empty() && a.bytes().all(|b| b.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&b)) {
                a.to_string()
            } else {
                format!("'{}'", a.replace('\'', "'\"'\"'"))
            }
        })
        .collect::<Vec<_>>()
        .join(" "))
}
