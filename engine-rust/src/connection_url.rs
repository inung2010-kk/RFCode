//! The user's BYOK base URL (RF-ENGINE-ARCH §3.6, GUARD3 #69 L2). Read on the text alone, no DNS.
//! Refused: anything but http(s), userinfo (`user:pass@`, it would be saved in plain text), a query or a
//! fragment (`?key=...`), a backslash, whitespace or control characters, a host that is not plain
//! letters/digits/`.`/`-` or `[::1]`, and a bad port. Plain http is allowed only as `Http`, which the caller must
//! confirm with the user first; a literal loopback IP (dotted-decimal 127.0.0.0/8 or `[::1]`) needs no confirmation.
//! The app (`ByokConnectionModel`, #71) uses the same loopback rule; terminal mode (E17) must use this one.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BaseUrl {
    Https,
    /// http to a literal loopback IP: never leaves this Mac.
    LoopbackHttp,
    /// Any other http: the user must confirm before a key is sent (the app asks; terminal mode E17 must too).
    Http,
}

pub(crate) fn classify(url: &str) -> Option<BaseUrl> {
    if url.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '?' | '#')) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let https = match scheme.to_ascii_lowercase().as_str() {
        "https" => true,
        "http" => false,
        _ => return None,
    };
    let authority = rest.split('/').next()?;
    if authority.contains('@') {
        return None;
    }
    // `host` keeps its brackets; `port` is what follows the `:` after the host, if any.
    let (host, port) = match authority.find(']') {
        Some(end) if authority.starts_with('[') => {
            let after = &authority[end + 1..];
            (&authority[..=end], if after.is_empty() { None } else { Some(after.strip_prefix(':')?) })
        }
        _ => match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        },
    };
    if let Some(p) = port {
        let digits = (1..=5).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
        if !digits || !(1..=65535).contains(&p.parse::<u32>().ok()?) {
            return None;
        }
    }
    let loopback = host == "[::1]" || is_loopback_v4(host);
    let plain = host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    if host.is_empty() || !(loopback || plain) {
        return None;
    }
    Some(match (https, loopback) {
        (true, _) => BaseUrl::Https,
        (false, true) => BaseUrl::LoopbackHttp,
        (false, false) => BaseUrl::Http,
    })
}

/// Four dotted decimal octets 0-255, no leading zeros, first one 127 (#71 / ARCH §3.6).
fn is_loopback_v4(host: &str) -> bool {
    let octets: Vec<&str> = host.split('.').collect();
    let decimal = |o: &&str| {
        (1..=3).contains(&o.len())
            && o.bytes().all(|b| b.is_ascii_digit())
            && (*o == "0" || !o.starts_with('0'))
            && o.parse::<u16>().is_ok_and(|v| v <= 255)
    };
    octets.len() == 4 && octets.iter().all(decimal) && octets[0] == "127"
}

#[cfg(test)]
mod tests {
    use super::{classify, BaseUrl::*};

    #[test]
    fn userinfo_query_fragment_and_odd_text_are_refused() {
        for u in [
            "https://user:pass@api.example.com/v1",
            "https://user@api.example.com",
            "https://api.example.com/v1?key=abc",
            "https://api.example.com/v1#k",
            "https://api.example.com\\@evil.example",
            "https://api.example.com/v 1",
            "https://api.example.com/\u{7f}",
            "ftp://api.example.com",
            "https:/api.example.com",
            "https://",
            "https://:443",
            "https://api.example.com:0",
            "https://api.example.com:65536",
            "https://api.example.com:+80",
            "https://api.example.com:",
            "https://%61pi.example.com",
            "https://[::2",
            "https://[fe80::1]",
            // GATES 13: only `[::1]` itself among IPv6 literals; other spellings of it are refused.
            "http://[::ffff:127.0.0.1]",
            "http://[0:0:0:0:0:0:0:1]",
            "http://[::1%25lo0]",
            "javascript://x",
        ] {
            assert_eq!(classify(u), None, "{u}");
        }
    }

    #[test]
    fn https_is_fine_and_http_needs_a_confirmation_unless_it_is_a_loopback_literal() {
        for (u, want) in [
            ("https://api.example.com/v1", Https),
            ("HTTPS://API.example.com:8443/v1/", Https),
            ("http://127.0.0.1:11434/v1", LoopbackHttp),
            ("http://127.255.0.9", LoopbackHttp),
            ("http://[::1]:8080/v1", LoopbackHttp),
            ("http://api.example.com/v1", Http),
            ("http://localhost:11434/v1", Http),
            ("http://127.1", Http),
            ("http://127.0.0.01", Http),
            ("http://0127.0.0.1", Http),
            ("http://127.0.0.256", Http),
            ("http://127.0.0.1.example.com", Http),
            ("http://0x7f.0.0.1", Http),
            ("http://128.0.0.1", Http),
            // GATES 13: a name is never loopback, whatever it resolves to (no DNS here).
            ("http://LOCALHOST", Http),
            ("http://localhost.:8080", Http),
            ("http://127.0.0.1.", Http),
            ("http://127.0.0.1.nip.io", Http),
            ("http://2130706433", Http),
            ("http://localhost.localdomain", Http),
        ] {
            assert_eq!(classify(u), Some(want), "{u}");
        }
    }
}
