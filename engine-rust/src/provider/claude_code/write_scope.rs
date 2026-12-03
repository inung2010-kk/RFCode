//! ADR-0002 §4.2 write path check for `Write`, `Edit`, `MultiEdit` and `NotebookEdit`: where would
//! the write really land? Walk from `/` one part at a time with `lstat` only, splicing in each link's
//! target, and refuse anything outside the session folder, through a hard link, not a plain file, or
//! under a protected name (`.claude`, `.mcp.json`, `.git/hooks`, `.git/config`, at any depth).
//! The check and the write are not atomic (§12).

use serde_json::Value;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

/// Links followed before giving up, as the kernel does.
const MAX_LINKS: usize = 40;

/// The refusal for one write call, or `None` to let Claude Code's own flow decide.
/// `root` is the session folder, `realpath`ed once when the session starts.
pub fn refusal(root: &Path, tool: &str, input: &Value) -> Option<String> {
    let key = if tool == "NotebookEdit" { "notebook_path" } else { "file_path" };
    let Some(p) = input.get(key).and_then(Value::as_str) else {
        return Some(format!("there is no {key}"));
    };
    let p = Path::new(p);
    if !p.is_absolute() {
        return Some("the path is not absolute".into());
    }
    let dotdot = p.components().any(|c| c == Component::ParentDir);
    if dotdot || p.to_string_lossy().chars().any(char::is_control) {
        return Some("the path has .. or a control character".into());
    }
    let Some(real) = walk(p) else {
        return Some("the path cannot be followed safely".into());
    };
    let Ok(inside) = real.strip_prefix(root) else {
        return Some("the path is outside the session folder".into());
    };
    let parts: Vec<String> = inside.iter().map(|c| c.to_string_lossy().into_owned()).collect();
    protected(&parts).then(|| "this path changes Claude Code or git behaviour".into())
}

/// The path a write to `p` would reach, or `None` if it is not a plain, singly linked file (or not
/// there yet) or `lstat` fails other than with "not found".
fn walk(p: &Path) -> Option<PathBuf> {
    let mut todo: VecDeque<OsString> = parts(p);
    let mut cur = PathBuf::from("/");
    let mut links = 0;
    let mut last: Option<std::fs::Metadata> = None;
    while let Some(part) = todo.pop_front() {
        if part == ".." {
            // `cur` holds no links, so its parent is the real parent; the kernel wants a folder here.
            if last.as_ref().is_some_and(|m| !m.is_dir()) {
                return None;
            }
            cur.pop();
            last = std::fs::symlink_metadata(&cur).ok();
            continue;
        }
        let next = cur.join(&part);
        match std::fs::symlink_metadata(&next) {
            Ok(m) if m.file_type().is_symlink() => {
                links += 1;
                let target = std::fs::read_link(&next).ok().filter(|_| links <= MAX_LINKS)?;
                if target.is_absolute() {
                    cur = PathBuf::from("/");
                }
                for t in parts(&target).into_iter().rev() {
                    todo.push_front(t);
                }
                last = None;
            }
            Ok(m) => {
                cur = next;
                last = Some(m);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                cur = next;
                last = None;
            }
            Err(_) => return None,
        }
    }
    match last {
        Some(m) if !m.file_type().is_file() || m.nlink() > 1 => None,
        _ => Some(cur),
    }
}

/// Normal parts of a path, `..` kept (only link targets can still have one here), `.` dropped.
fn parts(p: &Path) -> VecDeque<OsString> {
    p.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_owned()),
            Component::ParentDir => Some("..".into()),
            _ => None,
        })
        .collect()
}

/// §4.2 point 4, on the parts below the session folder: `.claude` or `.mcp.json` anywhere, or
/// `.git` followed by `hooks` or `config`, and everything under them.
fn protected(parts: &[String]) -> bool {
    let next = |i: usize, w: &str| parts.get(i + 1).is_some_and(|p| like(p, w));
    parts.iter().enumerate().any(|(i, p)| {
        like(p, ".claude") || like(p, ".mcp.json") || (like(p, ".git") && (next(i, "hooks") || next(i, "config")))
    })
}

/// Could the file system take `name` for `want` (lower-case ASCII)? ASCII ignores case; any other
/// character may stand for 1 to 3 ASCII letters (full case folding expands to at most 3).
pub fn like(name: &str, want: &str) -> bool {
    fn go(n: &[char], w: &[u8]) -> bool {
        match n.split_first() {
            None => w.is_empty(),
            Some((c, rest)) if c.is_ascii() => {
                w.first().is_some_and(|b| c.to_ascii_lowercase() as u8 == *b) && go(rest, &w[1..])
            }
            Some((_, rest)) => (1..=3.min(w.len()))
                .take_while(|&k| w[..k].iter().all(u8::is_ascii_lowercase))
                .any(|k| go(rest, &w[k..])),
        }
    }
    let n: Vec<char> = name.chars().collect();
    go(&n, want.as_bytes())
}
