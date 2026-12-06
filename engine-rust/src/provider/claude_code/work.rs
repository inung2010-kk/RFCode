//! ADR 0006 §3: a `claude` tool call as a work item (`_rf/work` `item`). Every string the app is shown
//! goes through `redact`; the tool's output itself is never part of an item, only counts read from it.

use crate::redact::redact;

use serde_json::{json, Map, Value};

/// At most this many test cases go in one item (ADR 0006 §2).
pub const MAX_CASES: usize = 200;
/// Byte limits of a shown `path` or `command`, and of a test case `name` (ADR 0006 §2).
pub const MAX_SHOWN_BYTES: usize = 1024;
pub const MAX_NAME_BYTES: usize = 256;
/// A provider call id longer than this is not sent (the app keys rows by it; cutting could join two).
pub const MAX_ID_BYTES: usize = 128;

/// `s` redacted, then cut to `max` bytes on a char boundary. In this order: a cut first could split a
/// secret so that the part left no longer looks like one.
fn shown(s: &str, max: usize) -> String {
    let mut r = redact(s);
    if r.len() > max {
        let end = (0..=max).rev().find(|&i| r.is_char_boundary(i)).unwrap_or(0);
        r.truncate(end);
    }
    r
}

fn kind(tool: &str) -> Option<&'static str> {
    match tool {
        "Read" => Some("read"),
        "Edit" | "MultiEdit" | "Write" => Some("edit"),
        "Bash" => Some("run"),
        _ => None,
    }
}

/// The item when the call starts, `None` for a tool outside ADR 0006 §3.
pub fn started(id: &str, tool: &str, input: &Value) -> Option<Value> {
    if id.is_empty() || id.len() > MAX_ID_BYTES {
        return None;
    }
    let mut item = Map::new();
    item.insert("id".into(), id.into());
    item.insert("kind".into(), kind(tool)?.into());
    item.insert("state".into(), "running".into());
    let shown = |k: &str| input[k].as_str().map(|s| Value::from(shown(s, MAX_SHOWN_BYTES)));
    if let Some(p) = shown("file_path") {
        item.insert("path".into(), p);
    }
    if let Some(c) = shown("command") {
        item.insert("command".into(), c);
    }
    Some(Value::Object(item))
}

/// The item when its result came: `text` is the whole result, before any cut for the card.
pub fn finished(id: &str, tool: &str, input: &Value, is_error: bool, text: &str) -> Option<Value> {
    let mut item = started(id, tool, input)?;
    let o = item.as_object_mut()?;
    let state = if is_error { "failed" } else { "done" };
    o.insert("state".into(), state.into());
    match tool {
        "Read" if !is_error => {
            o.insert("lines".into(), text.lines().count().into());
        }
        "Edit" | "MultiEdit" | "Write" if !is_error => {
            let (added, removed) = changed(tool, input);
            o.insert("added".into(), added.into());
            o.insert("removed".into(), removed.into());
        }
        "Bash" => {
            if let Some(t) = tests(text) {
                // A test run that failed still ran: its counts are the result (ADR 0006 §2). An error with
                // no failed test (a later build error, `cargo test && false`) stays `failed`, never green.
                o.insert("kind".into(), "test".into());
                let explained = matches!(t.counts, Some((_, f)) if f > 0);
                o.insert("state".into(), if is_error && !explained { "failed" } else { "done" }.into());
                if let Some((passed, failed)) = t.counts {
                    o.insert("passed".into(), passed.into());
                    o.insert("failed".into(), failed.into());
                }
                let cases: Vec<Value> = t
                    .cases
                    .into_iter()
                    .map(|(n, ok)| json!({"name": shown(&n, MAX_NAME_BYTES), "passed": ok}))
                    .collect();
                if !cases.is_empty() {
                    o.insert("cases".into(), cases.into());
                }
            }
        }
        _ => {}
    }
    Some(item)
}

/// Lines added and removed: per edit, the lines left after the lines both ends share.
fn changed(tool: &str, input: &Value) -> (usize, usize) {
    if tool == "Write" {
        return (input["content"].as_str().map_or(0, |c| c.lines().count()), 0);
    }
    let one = [input.clone()];
    let edits = match tool {
        "MultiEdit" => input["edits"].as_array().map_or(&[][..], Vec::as_slice),
        _ => &one[..],
    };
    edits.iter().fold((0, 0), |(a, r), e| {
        let old: Vec<&str> = e["old_string"].as_str().unwrap_or("").lines().collect();
        let new: Vec<&str> = e["new_string"].as_str().unwrap_or("").lines().collect();
        let head = old.iter().zip(&new).take_while(|(x, y)| x == y).count();
        let tail = old[head..].iter().rev().zip(new[head..].iter().rev()).take_while(|(x, y)| x == y).count();
        (a + new.len() - head - tail, r + old.len() - head - tail)
    })
}

struct Tests {
    counts: Option<(u64, u64)>,
    cases: Vec<(String, bool)>,
}

/// Test results in a command's output: the summary lines of cargo test, pytest, jest, vitest and
/// XCTest (summed over several), and per-case lines of cargo test, pytest -v and XCTest.
fn tests(text: &str) -> Option<Tests> {
    let (mut passed, mut failed, mut seen) = (0, 0, false);
    let mut cases = Vec::new();
    let num = |s: &str, word: &str| -> Option<u64> {
        let at = s.find(word)?;
        s[..at].trim_end().rsplit([' ', ',', '|', '(', ';']).next()?.parse().ok()
    };
    for line in text.lines() {
        let l = line.trim().trim_matches('=').trim();
        let summary = if let Some(r) = l.strip_prefix("test result:") {
            Some((num(r, " passed"), num(r, " failed")))
        } else if l.starts_with("Tests:") || l.starts_with("Tests ") {
            Some((num(l, " passed"), num(l, " failed")))
        } else if let Some(r) = l.strip_prefix("Executed ").filter(|r| r.contains(" test")) {
            let total = num(r, " test");
            let f = num(r, " failure").unwrap_or(0);
            total.map(|t| (Some(t.saturating_sub(f)), Some(f)))
        } else if l.starts_with(|c: char| c.is_ascii_digit())
            && (l.contains(" passed") || l.contains(" failed"))
            && l.contains(" in ")
        {
            Some((num(l, " passed"), num(l, " failed")))
        } else {
            None
        };
        if let Some((p, f)) = summary.filter(|(p, f)| p.is_some() || f.is_some()) {
            // XCTest prints a summary per suite and one for all of them; the last one counts.
            if l.starts_with("Executed ") {
                (passed, failed) = (0, 0);
            }
            (passed, failed, seen) = (passed + p.unwrap_or(0), failed + f.unwrap_or(0), true);
            continue;
        }
        if cases.len() >= MAX_CASES {
            continue;
        }
        if let Some(r) = l.strip_prefix("test ") {
            if let Some(n) = r.strip_suffix(" ... ok") {
                cases.push((n.to_owned(), true));
            } else if let Some(n) = r.strip_suffix(" ... FAILED") {
                cases.push((n.to_owned(), false));
            }
        } else if let Some(r) = l.strip_prefix("Test Case '") {
            if let Some((n, rest)) = r.split_once("' ") {
                if rest.starts_with("passed") || rest.starts_with("failed") {
                    cases.push((n.to_owned(), rest.starts_with("passed")));
                }
            }
        } else if l.contains("::") {
            if let Some(n) = l.strip_suffix(" PASSED").or_else(|| l.split(" PASSED ").next().filter(|n| *n != l)) {
                cases.push((n.to_owned(), true));
            } else if let Some(n) = l.strip_suffix(" FAILED").or_else(|| l.split(" FAILED ").next().filter(|n| *n != l))
            {
                cases.push((n.to_owned(), false));
            }
        }
    }
    (seen || !cases.is_empty()).then_some(Tests { counts: seen.then_some((passed, failed)), cases })
}
