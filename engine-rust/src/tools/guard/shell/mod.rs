//! E4 shell guard (RF-ENGINE-ARCH §5.1): refuses shell commands the approval card would not show truthfully.
//!
//! A port of `shellRefusal` in rf-code `packages/rf-code/src/guards.mjs` (a0ae9e1). The decisions and the
//! refusal sentences are kept exactly; `contracts/shell-guard/cases.jsonl` pins them (tests/shell_guard.rs).
//! The opencode-only parts (`SHELL_MARKER`, `onlyMarker`, `prepareShell`) are not ported.
//! JavaScript semantics kept on purpose: length counts UTF-16 units, `\s` and `trim()` use the JavaScript
//! whitespace set, `.` does not cross line terminators. No regex crate: every pattern is spelled out below.

mod lex;

use lex::{
    find_char, hidden_in_expansion, js_trim, name_char, name_start, nested_commands, statements, without_here_docs,
};
pub use lex::{is_invisible, js_space};

const LEADING_KEYWORDS: &[&str] = &["do", "then", "else", "elif", "if", "while", "until", "!", "time"];
const BARE_TESTS: &[&str] = &["[", "[[", "(("];
const NOT_COMMANDS: &[&str] = &[
    "export", "declare", "typeset", "local", "readonly", "integer", "float", "nameref", "unset", "let", "function",
    "select", "coproc", "for", "foreach", "case", "cd", "pushd", "popd", "chdir",
];
const MAX_COMMAND: usize = 10_000;

/// `^[A-Za-z_][A-Za-z0-9_]*(\[[^\]]*\])?\+?=`
fn is_assignment(w: &[char]) -> bool {
    if !w.first().is_some_and(|&c| name_start(c)) {
        return false;
    }
    let mut i = 1 + w[1..].iter().take_while(|&&c| name_char(c)).count();
    let at = |i: usize| w.get(i).copied();
    let rest_ok = |i: usize| at(i) == Some('=') || (at(i) == Some('+') && at(i + 1) == Some('='));
    if rest_ok(i) {
        return true;
    }
    if at(i) == Some('[') {
        if let Some(close) = find_char(w, ']', i + 1) {
            i = close + 1;
            return rest_ok(i);
        }
    }
    false
}

/// `REDIRECTION.exec(word)`: `Some(target is empty)` when the word is a redirection.
fn redirection(w: &[char]) -> Option<bool> {
    const OPS: &[&str] = &[">>", ">|", ">&", "<<<", "<<-", "<<", "<>", "<&", "&>>", "&>", ">", "<"];
    // ECMAScript refuses an empty match inside `( … )?`: an empty `\d*` is not tried first; the `&` and `{name}`
    // prefixes are, and "no prefix" comes last. So `&>|` is `&` + `>|` with no target, not `&>` + `|`.
    let digits = w.iter().take_while(|c| c.is_ascii_digit()).count();
    let mut prefixes = Vec::new();
    if digits > 0 {
        prefixes.push(digits);
    }
    if w.first() == Some(&'&') {
        prefixes.push(1);
    }
    if w.first() == Some(&'{') && w.get(1).is_some_and(|&c| name_start(c)) {
        let n = 2 + w[2..].iter().take_while(|&&c| name_char(c)).count();
        if w.get(n) == Some(&'}') {
            prefixes.push(n + 1);
        }
    }
    prefixes.push(0);
    for p in prefixes {
        for op in OPS {
            let op: Vec<char> = op.chars().collect();
            if w[p..].starts_with(&op) {
                let rest = &w[p + op.len()..];
                // `(.*)$`: `.` stops at line terminators, so a target holding one is no match at all.
                if rest.iter().any(|&c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')) {
                    return None;
                }
                return Some(rest.is_empty());
            }
        }
    }
    None
}

/// `^[A-Za-z0-9_./~+@%,:-]+$` and at least one letter or digit.
fn is_plain_name(w: &[char]) -> bool {
    !w.is_empty()
        && w.iter().all(|&c| c.is_ascii_alphanumeric() || "_./~+@%,:-".contains(c))
        && w.iter().any(|c| c.is_ascii_alphanumeric())
}

/// `/[<>]/.test(word.replace(/\\.|'[^']*'|"(\\.|[^"\\])*"/gs, ""))`
fn has_bare_angle(w: &[char]) -> bool {
    let mut i = 0;
    while i < w.len() {
        match w[i] {
            '\\' if i + 1 < w.len() => i += 2,
            '\'' if find_char(w, '\'', i + 1).is_some() => i = find_char(w, '\'', i + 1).unwrap_or(i) + 1,
            '"' => {
                let mut j = i + 1;
                while j < w.len() && w[j] != '"' {
                    j += if w[j] == '\\' { 2 } else { 1 };
                }
                if j < w.len() {
                    i = j + 1;
                } else {
                    i += 1;
                }
            }
            '<' | '>' => return true,
            _ => i += 1,
        }
    }
    false
}

const ASSIGNMENT_RUNS: &str = "an assignment in it runs a command or uses ( ), and nothing would ask about that; run the command on its own and pass its result as an argument (`cmd \"$(other)\"`, `echo $((n + 1))`) instead of storing it in a variable";

/// `None`: the command may go on to the approval step. `Some(reason)`: refused, with the sentence the model reads.
///
/// The check recurses once per nested `$(…)`, and only `MAX_COMMAND` bounds the nesting (about 3,300 levels).
/// That needs more than a tokio worker's 2 MiB stack in a debug build and nearly all of it in release, and a
/// stack overflow aborts the whole engine. So the check runs on its own thread with `GUARD_STACK`, and refuses
/// if that thread cannot be started or does not finish.
pub fn shell_refusal(command: &str) -> Option<String> {
    let cmd: Vec<char> = command.chars().collect();
    let worker = std::thread::Builder::new().name("rf-shell-guard".into()).stack_size(GUARD_STACK);
    match worker.spawn(move || refusal(&cmd)).map(|handle| handle.join()) {
        Ok(Ok(verdict)) => verdict,
        _ => Some("it could not be checked; try again".to_string()),
    }
}

/// Measured need at the deepest nesting under `MAX_COMMAND`: under 2 MiB in release, over 8 MiB in debug.
const GUARD_STACK: usize = 64 * 1024 * 1024;

fn refusal(command: &[char]) -> Option<String> {
    let r = |s: &str| Some(s.to_string());
    if js_trim(command).is_empty() {
        return r("there is no command");
    }
    if command.iter().map(|c| c.len_utf16()).sum::<usize>() > MAX_COMMAND {
        return r("it is too long to be shown for approval; put it in a script file and run that");
    }
    if command.iter().any(|&c| matches!(c, '\0'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}')) {
        return r("it contains control characters");
    }
    if command.iter().any(|&c| is_invisible(c)) {
        return r("it contains invisible or blank-looking characters");
    }
    let run = |pred: fn(char) -> bool, n: usize| command.split(|&c| !pred(c)).any(|s| s.len() >= n);
    if run(|c| c == ' ' || c == '\t', 200) || run(|c| c == '\n', 20) {
        return r("it contains a very long run of blank space");
    }
    let mut joined = Vec::with_capacity(command.len());
    let mut k = 0;
    while k < command.len() {
        if command[k] == '\\' && command.get(k + 1) == Some(&'\n') {
            k += 2;
        } else {
            joined.push(command[k]);
            k += 1;
        }
    }
    let text = without_here_docs(&joined);
    let Some(parsed) = statements(&text) else { return r("its quoting or brackets do not close") };
    if hidden_in_expansion(&text) {
        return r("it runs a command inside ${…} in backticks or <(…); write that as $(…)");
    }
    let Some(nested) = nested_commands(&text) else { return r("its quoting or brackets do not close") };
    for inner in nested {
        if js_trim(&inner).is_empty() {
            continue;
        }
        if let Some(reason) = refusal(&inner) {
            return Some(format!("a command inside it would not be asked about ({reason})"));
        }
    }
    for (index, words) in parsed.iter().enumerate() {
        let skip = words.iter().take_while(|w| LEADING_KEYWORDS.contains(&w.as_str())).count();
        let rest: Vec<Vec<char>> = words[skip..].iter().map(|w| w.chars().collect()).collect();
        let (mut first, mut has_redirection, mut i) = (None::<usize>, false, 0);
        while i < rest.len() {
            let word = &rest[i];
            if has_bare_angle(word) {
                has_redirection = true;
            }
            if first.is_none() && is_assignment(word) {
                if word.iter().any(|&c| c == '`' || c == '(')
                    || word.windows(3).any(|w| w[0] == '$' && w[1] == '{' && (js_space(w[2]) || w[2] == '|'))
                {
                    return r(ASSIGNMENT_RUNS);
                }
            } else if let Some(empty_target) = redirection(word) {
                has_redirection = true;
                if empty_target {
                    i += 1;
                }
            } else if first.is_none() {
                first = Some(i);
            }
            i += 1;
        }
        let Some(fi) = first else {
            if has_redirection {
                return r("part of it is a redirection with no command; write it with a command (for example `: > file`, or `cat > file`)");
            }
            continue;
        };
        let f: String = rest[fi].iter().collect();
        let fs = f.as_str();
        if fs == "foreach" || fs == "repeat" {
            return Some(format!("it uses zsh's `{fs}`; write an ordinary loop"));
        }
        if (fs == "for" || fs == "select")
            && parsed.get(index + 1).and_then(|n| n.first()).map(|w| w.as_str()) != Some("do")
        {
            return r("a loop in it has no `do`; write it as `for …; do …; done`");
        }
        let at_first = rest.iter().position(|w| *w == rest[fi]).unwrap_or(fi);
        if (fs == "[[" || fs == "((")
            && rest.iter().enumerate().any(|(at, w)| at > at_first && redirection(w).is_none())
        {
            return r("a test in it is followed directly by a command; write it as `if …; then …; fi`");
        }
        if fs == "[[`" || fs == "((`" || (fs == "[" && rest.iter().any(|w| w.contains(&'`'))) {
            return r("a test in it runs a command in backticks; run that command on its own");
        }
        if BARE_TESTS.contains(&fs) {
            if has_redirection {
                return r("a test in it has a redirection but no command");
            }
            continue;
        }
        if NOT_COMMANDS.contains(&fs) {
            if rest.iter().any(|w| w.contains(&'`') || w.windows(2).any(|p| "<>=".contains(p[0]) && p[1] == '(')) {
                return Some(format!("it runs a command in backticks or <(…) as part of `{fs}`, which is not asked about; run that command on its own"));
            }
            if has_redirection {
                return Some(format!("a redirection in it is attached to `{fs}`, which is not a command; use a real command (for example `: > file`)"));
            }
        }
        if fs != ":" && !is_plain_name(&rest[fi]) {
            let hint = if fs.contains(['<', '>']) {
                "; put a space before the redirection"
            } else if fs.starts_with(['*', '?']) {
                "; if this is the `*)` branch of a `case`, use `if`/`elif`/`else` instead"
            } else if fs == "+" || fs == "\\;" {
                "; quote the braces: `find … -exec cmd '{}' +`"
            } else {
                ""
            };
            return Some(format!(
                "part of it does not start with a plain command name ({}); write the command out{hint}",
                utf16_prefix(fs, 40)
            ));
        }
    }
    None
}

/// `s.slice(0, n)` in UTF-16 units. A cut through a surrogate pair cannot be a Rust string; it ends before the pair.
fn utf16_prefix(s: &str, n: usize) -> String {
    let mut units = 0;
    s.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= n
        })
        .collect()
}
