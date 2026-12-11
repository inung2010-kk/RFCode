//! Terminal mode (E17a, RF-ENGINE-ARCH §3.3, §3.6): `rf-code run <request>` and
//! `rf-code connect --base-url <url> --model <name>`. Same binary, same connection layer as the app:
//! `connect` goes through `Connections::set` and `run` through `session/prompt` on an in-process engine,
//! so `open_kind`'s lock check (ADR 0005 §5.1) holds here too.
//! - No approval UI, so every permission request is answered "cancelled" (an ask is a no). There is no
//!   allow-all flag and no key argument (keys never go on a command line, §3.6).
//! - A plain http base URL needs a yes typed in a terminal; without a terminal it is refused. Only a literal
//!   loopback IP skips that (`connection_url::classify`, GATES 12-03/12-04).
//! - `connect --preset <id>` (E17b, §3.6 terminal mode, v1.3.1 LOW-1): sent as `{presetId, model}` through
//!   `Connections::set`, the same preset branch as the app (E13b, GUARD3 #82 L3). The address comes only from
//!   the integrity-checked `presets.json` of the engine's own bundle (by realpath) and is never saved; a failed
//!   check refuses every preset with `preset_integrity_failed`. A typed `--base-url` is not affected.
//! - The command is `rf-code` in every message whatever `argv[0]` is: the bundle holds only
//!   `Contents/Helpers/rf-engine`, and a terminal reaches it through an `rf-code` link outside the bundle
//!   (#76 L2), which `presets::bundle_path` follows.

use crate::connection::{register, Connections};
use crate::connection_url::{classify, BaseUrl};
use crate::io::{Engine, Limits};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::rc::Rc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub const EXIT_OK: i32 = 0;
/// The connection or the turn failed; the code is on stderr.
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
/// The user (or the lack of a terminal) said no.
pub const EXIT_REFUSED: i32 = 3;

pub const COMMANDS: [&str; 2] = ["run", "connect"];

const USAGE: &str = "usage: rf-code run <request>\n       rf-code connect --base-url <url> --model <name>\n       rf-code connect --preset <id> --model <name>\n";

/// The terminal: `input` is read only for the http confirmation, and only when `tty` is true.
pub struct Term<'a> {
    pub input: &'a mut dyn BufRead,
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    pub tty: bool,
    /// stdout is a terminal: model text goes out through `printable` (GUARD3 #76 L1).
    pub out_tty: bool,
}

/// `main` on the process's own stdio, each stream asked whether it is a terminal (#78 L1, #82 L2).
pub fn stdio_main(args: &[String], c: &Rc<Connections>) -> i32 {
    use std::io::IsTerminal;
    let tty = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let out_tty = std::io::stdout().is_terminal();
    let (mut input, mut out, mut err) = (std::io::stdin().lock(), std::io::stdout(), std::io::stderr());
    main(args, c, Term { input: &mut input, out: &mut out, err: &mut err, tty, out_tty })
}

/// `args` starts at the command (`run` or `connect`). Returns the exit code.
pub fn main(args: &[String], c: &Rc<Connections>, t: Term) -> i32 {
    let code = match args.split_first() {
        Some((cmd, rest)) if cmd == "connect" => connect(rest, c, t.input, t.err, t.tty),
        Some((cmd, rest)) if cmd == "run" && !rest.is_empty() && !rest[0].starts_with('-') => {
            run(&rest.join(" "), c, t.out, t.out_tty, t.err)
        }
        _ => None,
    };
    code.unwrap_or_else(|| {
        let _ = t.err.write_all(USAGE.as_bytes());
        EXIT_USAGE
    })
}

/// `None`: a usage error.
fn connect(args: &[String], c: &Connections, input: &mut dyn BufRead, err: &mut dyn Write, tty: bool) -> Option<i32> {
    let (mut url, mut model, mut preset) = (None, None, None);
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let slot = match flag.as_str() {
            "--base-url" => &mut url,
            "--model" => &mut model,
            "--preset" => &mut preset,
            _ => return None,
        };
        if slot.replace(it.next()?).is_some() {
            return None;
        }
    }
    let model = model?;
    let url = match (url, preset) {
        (Some(url), None) => url.as_str(),
        (None, Some(id)) => return Some(connect_preset(id, model, c, err)),
        _ => return None,
    };
    match classify(url) {
        None => {
            let _ = err.write_all(b"rf-code: invalid base URL\n");
            return Some(EXIT_USAGE);
        }
        Some(BaseUrl::Https) => {}
        Some(BaseUrl::LoopbackHttp) => {
            let _ = err.write_all(b"rf-code: http to a loopback address: sent only within this Mac\n");
        }
        Some(BaseUrl::Http) => {
            let _ = err.write_all(
                b"rf-code: this base URL is plain http; the key and the requests would be sent unencrypted.\n",
            );
            if !tty {
                let _ = err.write_all(b"rf-code: refused: a plain http base URL needs a yes typed in a terminal\n");
                return Some(EXIT_REFUSED);
            }
            let _ = err.write_all(b"Continue? [y/N] ");
            let _ = err.flush();
            let mut answer = String::new();
            let yes = input.read_line(&mut answer).is_ok() && matches!(answer.trim(), "y" | "Y" | "yes" | "YES");
            if !yes {
                let _ = err.write_all(b"rf-code: not connected\n");
                return Some(EXIT_REFUSED);
            }
        }
    }
    let (s, _, _) = c.set(Some(json!({"kind": "byok", "params": {"baseUrl": url, "model": model}})));
    Some(report(&s, err))
}

/// A preset by id: `Connections` resolves and checks it, so only `{presetId, model}` is sent and saved.
fn connect_preset(id: &str, model: &str, c: &Connections, err: &mut dyn Write) -> i32 {
    let (s, _, refused) = c.set(Some(json!({"kind": "preset", "params": {"presetId": id, "model": model}})));
    match refused {
        Some(code @ "preset_integrity_failed") => {
            let _ = writeln!(err, "rf-code: {code}");
            EXIT_FAILED
        }
        Some("invalid_params") => {
            let list = c.preset_list().unwrap_or_default();
            let ids: Vec<&str> = list.as_array().into_iter().flatten().filter_map(|p| p["id"].as_str()).collect();
            if ids.contains(&id) {
                return report(&s, err);
            }
            let _ = writeln!(err, "rf-code: unknown preset; one of: {}", ids.join(", "));
            EXIT_USAGE
        }
        _ => report(&s, err),
    }
}

fn report(status: &Value, err: &mut dyn Write) -> i32 {
    if status["state"] == "ready" {
        let _ = writeln!(err, "rf-code: connected");
        return EXIT_OK;
    }
    let code = status["code"].as_str().unwrap_or("failed");
    let _ = writeln!(err, "rf-code: not connected ({code})");
    EXIT_FAILED
}

/// One `session/prompt` turn on an in-process engine: the answer text to `out`, an error code to `err`.
fn run(text: &str, c: &Rc<Connections>, out: &mut dyn Write, out_tty: bool, err: &mut dyn Write) -> Option<i32> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().ok()?;
    let mut engine = Engine::new(env!("CARGO_PKG_VERSION"), Limits::default(), |_| {});
    register(&mut engine, c);
    let (mut to_engine, engine_in) = tokio::io::duplex(64 * 1024);
    let (engine_out, from_engine) = tokio::io::duplex(64 * 1024);
    let prompt = json!({"jsonrpc": "2.0", "id": 1, "method": "session/prompt",
                        "params": {"sessionId": "rf-code", "prompt": [{"type": "text", "text": text}]}});
    let client = async move {
        let init = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": 1}});
        let mut lines = BufReader::new(from_engine).lines();
        let mut code = EXIT_FAILED;
        for msg in [init, prompt] {
            if to_engine.write_all(format!("{msg}\n").as_bytes()).await.is_err() {
                return code;
            }
        }
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(reply) = client_reply(&v) {
                let _ = to_engine.write_all(format!("{reply}\n").as_bytes()).await;
                continue;
            }
            let p = &v["params"];
            match v["method"].as_str() {
                Some("session/update") if p["update"]["sessionUpdate"] == "agent_message_chunk" => {
                    let text = p["update"]["content"]["text"].as_str().unwrap_or("");
                    let text = if out_tty { printable(text) } else { text.into() };
                    let _ = out.write_all(text.as_bytes());
                    let _ = out.flush();
                }
                Some("_rf/error") => {
                    let _ = writeln!(err, "rf-code: {}", p["code"].as_str().unwrap_or("failed"));
                }
                _ if v["id"] == 1 => {
                    code = if v["result"]["stopReason"].is_string() { EXIT_OK } else { EXIT_FAILED };
                    break;
                }
                _ => {}
            }
        }
        let _ = writeln!(out);
        drop(to_engine);
        code
    };
    let (_, code) = rt.block_on(async { tokio::join!(engine.serve(BufReader::new(engine_in), engine_out), client) });
    Some(code)
}

/// Model text for a terminal: C0 controls but `\n` and `\t`, DEL and C1 become U+FFFD, so an answer
/// cannot drive the terminal (ESC sequences, OSC 52 clipboard writes). Piped output stays as sent.
pub fn printable(s: &str) -> std::borrow::Cow<'_, str> {
    let bad = |c: char| (c < ' ' && c != '\n' && c != '\t') || ('\u{7f}'..='\u{9f}').contains(&c);
    if !s.contains(bad) {
        return s.into();
    }
    s.chars().map(|c| if bad(c) { '\u{fffd}' } else { c }).collect::<String>().into()
}

/// The answer to a request the engine sends us. No approval UI: a permission request is cancelled
/// (never an allow option); any other request is "method not found".
pub(crate) fn client_reply(v: &Value) -> Option<Value> {
    let (id, method) = (v.get("id")?, v.get("method")?.as_str()?);
    Some(if method == "session/request_permission" {
        json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}})
    } else {
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}})
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permission_request_is_answered_no() {
        let ask = json!({"jsonrpc": "2.0", "id": 7, "method": "session/request_permission",
                         "params": {"options": [{"optionId": "allow", "kind": "allow_always"}]}});
        assert_eq!(client_reply(&ask).unwrap()["result"], json!({"outcome": {"outcome": "cancelled"}}));
        let other = json!({"jsonrpc": "2.0", "id": "x", "method": "fs/write_text_file"});
        assert_eq!(client_reply(&other).unwrap()["error"]["code"], -32601);
        let note = json!({"jsonrpc": "2.0", "method": "session/update"});
        assert!(client_reply(&note).is_none());
    }

    #[test]
    fn printable_keeps_text_and_replaces_controls() {
        assert!(matches!(printable("a\tb\n한글 é"), std::borrow::Cow::Borrowed("a\tb\n한글 é")));
        let all: String = (0u32..0xa0).filter_map(char::from_u32).collect();
        let want: String =
            (0u32..0xa0)
                .map(|c| {
                    if (0x20..0x7f).contains(&c) || c == 9 || c == 10 {
                        char::from_u32(c).unwrap()
                    } else {
                        '\u{fffd}'
                    }
                })
                .collect();
        assert_eq!(printable(&all), want);
        assert_eq!(printable("\u{1b}]52;c;eA==\u{7}\r"), "\u{fffd}]52;c;eA==\u{fffd}\u{fffd}");
    }
}
