//! How the shell guard reads a command: JavaScript's space and invisible-character sets, here-documents,
//! statements and words, and commands nested in `$(…)`, backticks and `<(…)`. Each function mirrors the one of the
//! same name in rf-code guards.mjs (a0ae9e1); the verdicts that use them are in `super`.

#![cfg_attr(not(test), allow(dead_code))]

/// Characters `[^\S \n\t]|\p{Cf}|\p{Cc}(?<![\n\t])|\p{Default_Ignorable_Code_Point}|[\u2800\ufff0-\ufff8]`
/// matches under Unicode 17.0 (Node 24). Checked by a sweep of every code point against Node (E4b PR).
const INVISIBLE: &[(u32, u32)] = &[
    (0x0, 0x8),
    (0xB, 0x1F),
    (0x7F, 0xA0),
    (0xAD, 0xAD),
    (0x34F, 0x34F),
    (0x600, 0x605),
    (0x61C, 0x61C),
    (0x6DD, 0x6DD),
    (0x70F, 0x70F),
    (0x890, 0x891),
    (0x8E2, 0x8E2),
    (0x115F, 0x1160),
    (0x1680, 0x1680),
    (0x17B4, 0x17B5),
    (0x180B, 0x180F),
    (0x2000, 0x200F),
    (0x2028, 0x202F),
    (0x205F, 0x206F),
    (0x2800, 0x2800),
    (0x3000, 0x3000),
    (0x3164, 0x3164),
    (0xFE00, 0xFE0F),
    (0xFEFF, 0xFEFF),
    (0xFFA0, 0xFFA0),
    (0xFFF0, 0xFFFB),
    (0x110BD, 0x110BD),
    (0x110CD, 0x110CD),
    (0x13430, 0x1343F),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0000, 0xE0FFF),
];

pub fn is_invisible(c: char) -> bool {
    let c = c as u32;
    INVISIBLE.iter().any(|&(a, b)| a <= c && c <= b)
}

/// JavaScript `\s` (and what `String.prototype.trim` removes).
pub fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

pub(super) fn js_trim(s: &[char]) -> &[char] {
    let start = s.iter().position(|&c| !js_space(c)).unwrap_or(s.len());
    let end = s.iter().rposition(|&c| !js_space(c)).map_or(start, |e| e + 1);
    &s[start..end]
}

pub(super) fn name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}
pub(super) fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}
pub(super) fn find(text: &[char], pat: &str, from: usize) -> Option<usize> {
    let p: Vec<char> = pat.chars().collect();
    (from..text.len().saturating_sub(p.len() - 1)).find(|&i| text[i..].starts_with(&p))
}
pub(super) fn find_char(text: &[char], c: char, from: usize) -> Option<usize> {
    text.get(from..)?.iter().position(|&x| x == c).map(|p| p + from)
}

/// Splits into statements (lists of words); `None` when something does not close.
pub(super) fn statements(text: &[char]) -> Option<Vec<Vec<String>>> {
    let (mut out, mut words, mut word, mut started) = (Vec::new(), Vec::<String>::new(), String::new(), false);
    fn end_word(words: &mut Vec<String>, word: &mut String, started: &mut bool) {
        if *started {
            words.push(std::mem::take(word));
        }
        word.clear();
        *started = false;
    }
    let group = |i: usize, open: char, close: char| -> Option<usize> {
        let mut depth = 0i64;
        for (j, &c) in text.iter().enumerate().skip(i) {
            if c == open {
                depth += 1;
            } else if c == close {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
        }
        None
    };
    let s = |a: usize, b: usize| text[a..b].iter().collect::<String>();
    let mut i = 0;
    macro_rules! end_statement {
        () => {{
            end_word(&mut words, &mut word, &mut started);
            if !words.is_empty() {
                out.push(std::mem::take(&mut words));
            }
        }};
    }
    while i < text.len() {
        let c = text[i];
        let next = text.get(i + 1).copied();
        if c == '\\' {
            word.push(c);
            word.push(next?);
            i += 1;
            started = true;
        } else if c == '\'' || c == '"' || c == '`' {
            let mut j = i + 1;
            let mut close = None;
            while j < text.len() {
                if text[j] == '\\' && c != '\'' {
                    j += 1;
                } else if text[j] == c {
                    close = Some(j);
                    break;
                }
                j += 1;
            }
            let close = close?;
            word += &s(i, close + 1);
            started = true;
            i = close;
        } else if c == '$' && (next == Some('(') || next == Some('{')) {
            let open = next.unwrap_or('(');
            let end = group(i + 1, open, if open == '(' { ')' } else { '}' })?;
            word += &s(i, end + 1);
            started = true;
            i = end;
        } else if c == '(' && word.ends_with(['<', '>', '=']) {
            let end = group(i, '(', ')')?;
            word += &s(i, end + 1);
            i = end;
        } else if c == '[' && next == Some('[') && !started {
            let end = find(text, "]]", i + 2)?;
            words.push(if text[i..end + 2].contains(&'`') { "[[`" } else { "[[" }.into());
            i = end + 1;
        } else if c == '(' && next == Some('(') && !started {
            let end = find(text, "))", i + 2)?;
            words.push(if text[i..end + 2].contains(&'`') { "((`" } else { "((" }.into());
            i = end + 1;
        } else if matches!(c, ';' | '\n' | '|' | '(' | ')' | '{' | '}') {
            if c == '|' && word.ends_with('>') {
                word.push(c);
            } else if c == '{' && next == Some('}') {
                word += "{}";
                started = true;
                i += 1;
            } else if let Some(n) = (c == '{' && !started).then(|| fd_brace(&text[i..])).flatten() {
                word += &s(i, i + n - 1);
                started = true;
                i += n - 2;
            } else {
                end_statement!();
            }
        } else if c == '&' {
            if next == Some('&') {
                end_statement!();
                i += 1;
            } else if word.ends_with(['<', '>']) || next == Some('>') {
                word.push(c);
                started = true;
            } else {
                end_statement!();
            }
        } else if c == ' ' || c == '\t' {
            end_word(&mut words, &mut word, &mut started);
        } else if c == '#' && !started {
            match find_char(text, '\n', i) {
                None => break,
                Some(end) => i = end - 1,
            }
        } else {
            word.push(c);
            started = true;
        }
        i += 1;
    }
    end_statement!();
    Some(out)
}

/// `^\{[A-Za-z_][A-Za-z0-9_]*\}[<>]`: the match length.
fn fd_brace(t: &[char]) -> Option<usize> {
    if !t.get(1).is_some_and(|&c| name_start(c)) {
        return None;
    }
    let n = 2 + t[2..].iter().take_while(|&&c| name_char(c)).count();
    (t.get(n) == Some(&'}') && matches!(t.get(n + 1), Some('<' | '>'))).then_some(n + 2)
}

pub(super) fn hidden_in_expansion(text: &[char]) -> bool {
    let (mut depth, mut double, mut i) = (0u32, false, 0);
    while i < text.len() {
        let c = text[i];
        let next = text.get(i + 1).copied();
        if c == '\\' {
            i += 1;
        } else if c == '"' && depth == 0 {
            double = !double;
        } else if c == '\'' && depth == 0 && !double {
            if let Some(close) = find_char(text, '\'', i + 1) {
                i = close;
            }
        } else if c == '$' && next == Some('{') {
            depth += 1;
            i += 1;
        } else if c == '}' && depth > 0 {
            depth -= 1;
        } else if depth > 0 && (c == '`' || ("<>=".contains(c) && next == Some('('))) {
            return true;
        }
        i += 1;
    }
    false
}

pub(super) fn nested_commands(text: &[char]) -> Option<Vec<Vec<char>>> {
    let (mut found, mut double, mut i) = (Vec::new(), false, 0);
    while i < text.len() {
        let c = text[i];
        if c == '\\' {
            i += 1;
        } else if c == '"' {
            double = !double;
        } else if c == '#' && !double && (i == 0 || js_space(text[i - 1]) || text[i - 1] == ';') {
            match find_char(text, '\n', i) {
                None => break,
                Some(end) => i = end,
            }
        } else if c == '\'' {
            if let (false, Some(close)) = (double, find_char(text, '\'', i + 1)) {
                let quoted = &text[i + 1..close];
                if find(quoted, "$(", 0).is_some() || quoted.contains(&'`') {
                    let spaced: Vec<char> = quoted.iter().map(|&q| if q == '\'' { ' ' } else { q }).collect();
                    found.extend(nested_commands(&spaced)?);
                }
                i = close;
            }
        } else if c == '`' {
            let mut j = i + 1;
            let mut close = None;
            while j < text.len() {
                if text[j] == '\\' {
                    j += 1;
                } else if text[j] == '`' {
                    close = Some(j);
                    break;
                }
                j += 1;
            }
            let close = close?;
            found.push(text[i + 1..close].to_vec());
            i = close;
        } else if c == '(' && i > 0 && "$<>=".contains(text[i - 1]) {
            let mut depth = 0i64;
            let mut close = None;
            for (j, &x) in text.iter().enumerate().skip(i) {
                if x == '(' {
                    depth += 1;
                } else if x == ')' {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(j);
                        break;
                    }
                }
            }
            let close = close?;
            let inner = &text[i + 1..close];
            if inner.first() == Some(&'(') && text[i - 1] == '$' {
                found.extend(nested_commands(inner)?);
            } else {
                found.push(inner.to_vec());
            }
            i = close;
        }
        i += 1;
    }
    Some(found)
}

/// `/<<-?\s*(['"]?)([A-Za-z_][A-Za-z0-9_]*)\1/.exec(line)`: the delimiter of the leftmost match.
fn here_doc_word(line: &[char]) -> Option<Vec<char>> {
    for p in 0..line.len() {
        if !line[p..].starts_with(&['<', '<']) {
            continue;
        }
        let mut i = p + 2;
        if line.get(i) == Some(&'-') {
            i += 1;
        }
        i += line[i..].iter().take_while(|&&c| js_space(c)).count();
        let quote = line.get(i).copied().filter(|&c| c == '\'' || c == '"');
        if quote.is_some() {
            i += 1;
        }
        if !line.get(i).is_some_and(|&c| name_start(c)) {
            continue;
        }
        let end = i + 1 + line[i + 1..].iter().take_while(|&&c| name_char(c)).count();
        if quote.is_none() || line.get(end).copied() == quote {
            return Some(line[i..end].to_vec());
        }
    }
    None
}

pub(super) fn without_here_docs(command: &[char]) -> Vec<char> {
    let lines: Vec<&[char]> = command.split(|&c| c == '\n').collect();
    let mut kept: Vec<&[char]> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        kept.push(lines[i]);
        if let Some(word) = here_doc_word(lines[i]) {
            let mut end = i + 1;
            while end < lines.len() && js_trim(lines[end]) != word.as_slice() {
                end += 1;
            }
            i = end;
        }
        i += 1;
    }
    kept.join(&'\n')
}

#[cfg(test)]
mod tests {
    use super::*;

    type Old = (String, Option<Vec<Vec<String>>>, Vec<String>, String, bool);

    /// `[command, statements, nestedCommands, withoutHereDocs, hiddenInExpansion]` as the old guard returns them.
    const OLD: &str = r#"["ls -la; echo hi | wc",[["ls","-la"],["echo","hi"],["wc"]],[],"ls -la; echo hi | wc",false]
["[[ -f x ]] && cat x",[["[["],["cat","x"]],[],"[[ -f x ]] && cat x",false]
["cat <<EOF\nrm -rf /\nEOF\nls",[["cat","<<EOF"],["rm","-rf","/"],["EOF"],["ls"]],[],"cat <<EOF\nls",false]
["cat <<-'END'\nx\n  END\necho",[["cat","<<-'END'"],["x"],["END"],["echo"]],[],"cat <<-'END'\necho",false]
["echo ${x:-`id`}",[["echo","${x:-`id`}"]],["id"],"echo ${x:-`id`}",true]
["diff <(ls a) >(cat)",[["diff","<(ls a)",">(cat)"]],["ls a","cat"],"diff <(ls a) >(cat)",false]
["echo # $(id)\nls",[["echo"],["ls"]],[],"echo # $(id)\nls",false]
["echo \"unclosed",null,[],"echo \"unclosed",false]"#;

    #[test]
    fn readers_return_what_the_old_guard_returns() {
        for line in OLD.lines() {
            let (cmd, words, nested, text, hidden): Old = serde_json::from_str(line).expect("case");
            let chars: Vec<char> = cmd.chars().collect();
            assert_eq!(statements(&chars), words, "statements {cmd:?}");
            let got: Option<Vec<String>> =
                nested_commands(&chars).map(|n| n.iter().map(|c| c.iter().collect()).collect());
            assert_eq!(got, Some(nested), "nested {cmd:?}");
            assert_eq!(without_here_docs(&chars).iter().collect::<String>(), text, "here-docs {cmd:?}");
            assert_eq!(hidden_in_expansion(&chars), hidden, "hidden {cmd:?}");
        }
    }

    #[test]
    fn character_sets_hold_their_edges() {
        for c in ['\u{feff}', '\u{a0}', '\u{2028}', '\u{3000}'] {
            assert!(js_space(c) && is_invisible(c), "{c:?}");
        }
        for c in ['\u{85}', '\u{180e}'] {
            assert!(!js_space(c) && is_invisible(c), "{c:?}");
        }
        for c in [' ', '\n', '\t', 'a', '가', '😀', '\u{2801}'] {
            assert!(!is_invisible(c), "{c:?}");
        }
        assert!(is_invisible('\u{e0001}'));
    }
}
