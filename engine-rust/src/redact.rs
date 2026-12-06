//! Masks key- and token-looking parts of text the app shows (work events: paths, commands, test
//! names). It is a display filter, not a secret store guard: it errs on masking too much. Masked
//! parts become `[redacted]`; everything else, separators included, is kept as it was.

pub const MASK: &str = "[redacted]";

/// Prefixes of well-known key and token formats.
const PREFIXES: &[&str] = &[
    "sk-",
    "sk_",
    "rk_",
    "pk_live_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxa-",
    "xoxb-",
    "xoxp-",
    "xoxs-",
    "AKIA",
    "ASIA",
    "AIza",
    "ya29.",
    "eyJ",
    "npm_",
    "hf_",
];
/// Name parts that mark the value after them as secret: `NAME=v`, `--name v`, `name: v`.
const NAMES: &[&str] =
    &["KEY", "TOKEN", "SECRET", "PASSWORD", "PASSWD", "AUTHORIZATION", "BEARER", "CREDENTIAL", "COOKIE"];

/// Flags whose value is a password though their names hold none of `NAMES` (`--auth v`, `--pass v`).
const SECRET_FLAGS: &[&str] = &["AUTH", "PASS", "PWD", "PW"];
/// Flags whose value is `user:password` (`curl -u user:pw`, `--user user:pw`): the part after ':' is masked.
const USER_FLAGS: &[&str] = &["-u", "--user", "--proxy-user", "-U"];
/// Auth schemes after a secret name: the word after them is the secret (`Authorization: Basic v`).
const SCHEMES: &[&str] = &["BASIC", "BEARER", "DIGEST", "TOKEN"];

/// `--user=admin:pw` → `Some("--user=admin")`: the part before the password.
fn user_eq(w: &str) -> Option<&str> {
    let (flag, v) = w.split_once('=')?;
    let c = v.find(':')?;
    (USER_FLAGS.contains(&flag) && c + 1 < v.len()).then(|| &w[..flag.len() + 1 + c])
}

fn separator(c: char) -> bool {
    c.is_whitespace() || "'\"`,;()[]{}<>|".contains(c)
}

/// A bare name (`--api-key`, `TOKEN`, `Authorization:`) containing one of `NAMES`. Paths are not names.
fn secret_name(name: &str) -> bool {
    let n = name.trim_start_matches('-').trim_end_matches(':').to_ascii_uppercase();
    !n.is_empty()
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && NAMES.iter().any(|k| n.contains(k))
}

/// A token in one of the known formats, or a long run that looks random: hex, or mixed case with at least
/// one digit in eight (base64). Names (`e17b_preset_..._test`, `testMigrationOf2026Presets`) are not.
fn secret_value(v: &str) -> bool {
    if v.len() >= 12 && PREFIXES.iter().any(|p| v.starts_with(p)) {
        return true;
    }
    let digits = v.chars().filter(char::is_ascii_digit).count();
    v.len() >= 32
        && v.chars().all(|c| c.is_ascii_alphanumeric() || "_-+=".contains(c))
        && digits >= 4
        && digits * 8 >= v.len()
        && (v.chars().any(|c| c.is_ascii_uppercase()) || v.chars().all(|c| c.is_ascii_hexdigit()))
}

fn token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_-.+=".contains(c)
}

/// A piece between '/', ':' and '@': whole, or a known-format token starting inside it
/// (`login_with_sk-...`), or a random run between '_' and '-'.
fn piece(p: &str) -> String {
    if secret_value(p) {
        return MASK.into();
    }
    let mut out = String::with_capacity(p.len());
    let (mut i, mut run) = (0, 0);
    while i < p.len() {
        // `run` is where the token run holding `i` ends; it is found once per run, so this is linear.
        if i >= run {
            run = p[i..].find(|c| !token_char(c)).map_or(p.len(), |n| i + n).max(i + 1);
        }
        let boundary = i == 0 || !p[..i].ends_with(|c: char| c.is_ascii_alphanumeric());
        if boundary && PREFIXES.iter().any(|x| p[i..].starts_with(x)) && secret_value(&p[i..run]) {
            out.push_str(MASK);
            i = run;
            continue;
        }
        let c = p[i..].chars().next().unwrap_or_default();
        out.push(c);
        i += c.len_utf8();
    }
    out.split_inclusive(['_', '-'])
        .map(|part| {
            let (body, sep) = part.split_at(part.trim_end_matches(['_', '-']).len());
            if secret_value(body) {
                format!("{MASK}{sep}")
            } else {
                part.to_string()
            }
        })
        .collect()
}

fn pieces(s: &str) -> String {
    s.split_inclusive(['/', ':', '@'])
        .map(|part| {
            let (body, sep) = part.split_at(part.trim_end_matches(['/', ':', '@']).len());
            piece(body) + sep
        })
        .collect()
}

/// `--auth`, `--pass`, `--pass-in`, `--pwd`: a long flag with a word of `SECRET_FLAGS`.
fn secret_flag(w: &str) -> bool {
    w.strip_prefix("--").is_some_and(|f| f.to_ascii_uppercase().split(['-', '_']).any(|p| SECRET_FLAGS.contains(&p)))
}

/// The name of the `k=v` pair ending at `eq`: after the last query or fragment mark.
fn key_before(w: &str, eq: usize) -> &str {
    &w[w[..eq].rfind(['?', '&', ';', '#']).map_or(0, |i| i + 1)..eq]
}

/// Whether the value comes in the next word: a bare secret name (`--api-key`, `Authorization:`) or one
/// ending in `=` (`TOKEN="v"`, `TOKEN= v`).
fn names_next(w: &str) -> bool {
    // Shell quoting left on the name: `TOKEN=$'v'`, `TOKEN=\"v\"`, `\"api_key\": \"v\"`.
    let w = w.trim_end_matches(['$', '\\']);
    if secret_flag(w) {
        return true;
    }
    match w.strip_suffix('=') {
        Some(k) => secret_name(key_before(k, k.len())),
        None => !w.contains('=') && secret_name(w),
    }
}

/// One word (no separators): `k=v` pairs, also inside a query (`?a=1&token=x`), `name:value`, URL user
/// info (`scheme://user:pass@host`) and tokens anywhere in the word.
fn word(w: &str) -> String {
    let mut out = String::with_capacity(w.len());
    let mut rest = w;
    // A loop, not recursion: `x://@x://@...` must not grow the stack with the input.
    loop {
        if let Some(c) = rest.find(':').filter(|&c| c + 1 < rest.len() && !rest[c..].starts_with("://")) {
            if !rest[..c].contains('=') && secret_name(&rest[..c]) {
                out.push_str(&rest[..c]);
                out.push(':');
                out.push_str(MASK);
                return out;
            }
        }
        match rest.find("://").and_then(|s| rest[s + 3..].find('@').map(|a| (s + 3, s + 3 + a))) {
            Some((start, at)) if !rest[start..at].contains('/') => {
                out.push_str(&rest[..start]);
                out.push_str(MASK);
                rest = &rest[at..];
            }
            _ => break,
        }
    }
    while let Some(eq) = rest.find('=') {
        let key = key_before(rest, eq);
        let end = rest[eq + 1..].find('&').map_or(rest.len(), |i| eq + 1 + i);
        out.push_str(&pieces(&rest[..eq]));
        out.push('=');
        let v = &rest[eq + 1..end];
        out.push_str(&if !v.is_empty() && (secret_name(key) || secret_flag(key)) { MASK.into() } else { pieces(v) });
        rest = &rest[end..];
    }
    out.push_str(&pieces(rest));
    out
}

/// Only this much of the input is read and returned: what is shown is far shorter (ADR 0006 §2), and
/// this bounds the time and memory any input can take.
pub const MAX_INPUT_BYTES: usize = 64 * 1024;

/// `s` (its first `MAX_INPUT_BYTES`) with secrets masked. A word right after a secret name (`--api-key X`,
/// `--pass X`, `Authorization: Bearer X`, `Authorization: Basic X`, `TOKEN= X`, `"api_key": "X"`) is
/// masked whole; a lone `:`, `=`, `$` or `\` between them keeps it so. An object or array right after a
/// secret name (`{"token": {"a": 1, "b": "X"}}`, `TOKEN={X}:x`) is masked whole, keys too, to its close. After `-u`/`--user` the part after ':' is masked.
pub fn redact(s: &str) -> String {
    let s = &s[..(0..=s.len().min(MAX_INPUT_BYTES)).rev().find(|&i| s.is_char_boundary(i)).unwrap_or(0)];
    let mut out = String::with_capacity(s.len());
    let (mut after_name, mut after_user) = (false, false);
    // Depth inside an object or array that is the value of a secret name; every word in it is masked.
    let mut nest = 0usize;
    // Inside that object: the open string's quote, whether its strings use `\"` (escaped JSON in a
    // shell word), and whether the last word ended in an odd `\`. A close in a string does not count.
    let (mut quote, mut escaped_mode, mut prev_bs) = (None::<char>, None::<bool>, false);
    let mut rest = s;
    while !rest.is_empty() {
        let sep = rest.find(|c: char| !separator(c)).unwrap_or(rest.len());
        let lead = &rest[..sep];
        out.push_str(lead);
        for (i, c) in lead.chars().enumerate() {
            if nest > 0 && (c == '"' || c == '\'') {
                let escaped = i == 0 && prev_bs;
                if escaped == *escaped_mode.get_or_insert(escaped) {
                    quote = match quote {
                        None => Some(c),
                        Some(q) if q == c => None,
                        q => q,
                    };
                }
                continue;
            }
            match c {
                // An open in a string still counts (masks longer, never shorter than counting all).
                '{' | '[' if nest > 0 || after_name => nest += 1,
                '}' | ']' if nest > 0 && quote.is_none() => nest -= 1,
                _ => {}
            }
            if nest == 0 {
                (quote, escaped_mode) = (None, None);
            }
        }
        rest = &rest[sep..];
        let end = rest.find(separator).unwrap_or(rest.len());
        if end == 0 {
            continue;
        }
        let w = &rest[..end];
        rest = &rest[end..];
        prev_bs = (w.len() - w.trim_end_matches('\\').len()) % 2 == 1;
        // Inside a secret object every word is masked, but the state below runs as if it were not, so
        // what follows the object is masked at least as before.
        let at = out.len();
        let plain = w == ":" || w == "=" || w.trim_matches(['$', '\\']).is_empty();
        if plain {
            out.push_str(w);
        } else if after_name && (nest > 0 || lead.contains('{')) && rest.trim_start_matches(separator).starts_with(':')
        {
            // A key in the secret object: masked, and the name state is kept for after the object.
            // `nest > 0` only matters for a later key while the name state is still set (after a scheme
            // value); every word inside is masked below either way, so dropping it changes what is shown
            // only after such an object. Kept so the name state never depends on where the key sits.
            out.push_str(MASK);
        } else if after_name && !w.starts_with('-') {
            out.push_str(MASK);
            after_name = SCHEMES.iter().any(|x| w.eq_ignore_ascii_case(x)) || names_next(w);
        } else if let Some(user) = user_eq(w) {
            out.push_str(user);
            out.push(':');
            out.push_str(MASK);
            after_name = names_next(w);
        } else if after_user && !w.starts_with('-') && w.contains(':') {
            out.push_str(&word(&w[..w.find(':').unwrap_or(0)]));
            out.push(':');
            out.push_str(MASK);
            // `-u password: v`: a name stays a name after a user flag.
            after_name = names_next(w);
        } else {
            out.push_str(&word(w));
            after_name = names_next(w);
        }
        if nest > 0 && !plain {
            out.truncate(at);
            out.push_str(MASK);
        }
        after_user = USER_FLAGS.contains(&w);
    }
    out
}
