//! ADR-0003 T1·T3 for one authorization attempt. A mock authorization server (`authorize`) reads
//! the URL the engine built and answers with a callback query, the way the real one redirects.

use rf_engine::auth::chatgpt::{s256, Account, Attempt, AuthError, DYNAMIC_CLIENT, SCOPE};

const EP: &str = "https://auth.example.test/authorize";
const HOST: &str = "urn:uuid:00000000-0000-4000-8000-000000000000";
const ISSUED: &str = "oaiapp_test1";

fn params(url: &str) -> Vec<(String, String)> {
    let q = url.strip_prefix(EP).and_then(|r| r.strip_prefix('?')).expect("endpoint as given");
    let un = |s: &str| {
        let b = s.as_bytes();
        let (mut out, mut i) = (Vec::new(), 0);
        while i < b.len() {
            if b[i] == b'%' {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                assert!(b[i].is_ascii_alphanumeric() || b"-._~".contains(&b[i]), "unencoded byte in {s}");
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    };
    q.split('&').map(|p| p.split_once('=').map(|(k, v)| (un(k), un(v))).unwrap()).collect()
}

fn get<'a>(p: &'a [(String, String)], k: &str) -> Option<&'a str> {
    p.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
}

/// The mock server: checks the request and answers `code`, `state` and `client_id` as given.
fn authorize(a: &Attempt, client_id: Option<&str>) -> String {
    let p = params(&a.authorize_url(EP));
    assert_eq!(get(&p, "code_challenge"), Some(s256(a.verifier().expose()).as_str()));
    let mut q = format!("code=c0de&scope={}&state={}", SCOPE.replace(' ', "+"), get(&p, "state").unwrap());
    if let Some(id) = client_id {
        q += &format!("&client_id={id}");
    }
    q
}

fn returning(email: Option<&str>) -> Account {
    Account::Returning { client_id: ISSUED.into(), email: email.map(Into::into) }
}

#[test]
fn authorize_url_carries_exactly_the_official_parameters() {
    let a = Attempt::new(Account::New, HOST, 54321).unwrap();
    let p = params(&a.authorize_url(EP));
    let names: Vec<&str> = p.iter().map(|(k, _)| k.as_str()).collect();
    let want = "client_id agent_name_hint ext_agent_host_id response_type redirect_uri scope resource state nonce";
    assert_eq!(names.join(" "), format!("{want} code_challenge_method code_challenge"));
    assert_eq!(get(&p, "client_id"), Some(DYNAMIC_CLIENT));
    assert_eq!(get(&p, "agent_name_hint"), Some("RF Code"));
    assert_eq!(get(&p, "ext_agent_host_id"), Some(HOST));
    assert_eq!(get(&p, "redirect_uri"), Some(a.redirect_uri()));
    assert_eq!(a.redirect_uri(), format!("{}://127.0.0.1:54321/auth/callback", "http"));
    assert_eq!(get(&p, "scope"), Some(SCOPE));
    assert_eq!(get(&p, "resource"), Some("https://api.openai.com/v1"));
    assert_eq!(get(&p, "code_challenge_method"), Some("S256"));
    assert_eq!(get(&p, "nonce"), Some(a.nonce().expose()));

    // Returning: issued ID, `login_hint`, no `agent_name_hint`, and never `id_token_hint` (§3.2).
    let a = Attempt::new(returning(Some("u+1@example.test")), HOST, 1455).unwrap();
    let p = params(&a.authorize_url(EP));
    assert_eq!(get(&p, "client_id"), Some(ISSUED));
    assert_eq!(get(&p, "login_hint"), Some("u+1@example.test"));
    assert!(get(&p, "agent_name_hint").is_none() && get(&p, "id_token_hint").is_none());
    let a = Attempt::new(returning(None), HOST, 1455).unwrap();
    assert!(get(&params(&a.authorize_url(EP)), "login_hint").is_none());
}

#[test]
fn every_attempt_has_fresh_values_and_rfc7636_shapes() {
    // RFC 7636 appendix B.
    assert_eq!(s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    let mut seen = std::collections::HashSet::new();
    for _ in 0..50 {
        let a = Attempt::new(Account::New, HOST, 1455).unwrap();
        let p = params(&a.authorize_url(EP));
        for v in [get(&p, "state").unwrap(), a.nonce().expose(), a.verifier().expose()] {
            assert_eq!(v.len(), 43);
            assert!(v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
            assert!(seen.insert(v.to_owned()), "a value came twice");
        }
    }
}

#[test]
fn state_is_checked_before_anything_else() {
    let a = Attempt::new(Account::New, HOST, 1455).unwrap();
    let other = Attempt::new(Account::New, HOST, 1455).unwrap();
    let good = authorize(&a, Some(ISSUED));
    assert_eq!(a.finish(&good).unwrap().client_id, ISSUED);
    // Another attempt's callback, a missing state, and a state with an error all stop at state.
    assert_eq!(other.finish(&good).unwrap_err(), AuthError::StateMismatch);
    assert_eq!(a.finish("code=c0de&client_id=oaiapp_x").unwrap_err(), AuthError::StateMismatch);
    assert_eq!(a.finish("error=access_denied&state=nope").unwrap_err(), AuthError::StateMismatch);
    let st = get(&params(&a.authorize_url(EP)), "state").unwrap().to_owned();
    assert_eq!(a.finish(&format!("state={}X", st)).unwrap_err(), AuthError::StateMismatch);
    assert_eq!(a.finish(&format!("state={}", &st[..42])).unwrap_err(), AuthError::StateMismatch);
    // Two states: refused, never "first one wins".
    assert_eq!(a.finish(&format!("{good}&state=x")).unwrap_err(), AuthError::Malformed);
    assert_eq!(a.finish(&format!("state=x&{good}")).unwrap_err(), AuthError::Malformed);
    assert_eq!(a.finish(&format!("{good}&e=%zz")).unwrap_err(), AuthError::Malformed);
    assert_eq!(a.finish(&format!("{good}&e=%ff")).unwrap_err(), AuthError::Malformed);
    // Declined consent and other OAuth errors, with our state: no code is returned.
    assert_eq!(
        a.finish(&format!("error=access_denied&state={st}&code=c0de&client_id={ISSUED}")).unwrap_err(),
        AuthError::ConsentDeclined
    );
    assert_eq!(
        a.finish(&format!("error=server_error&state={st}&code=c0de&client_id={ISSUED}")).unwrap_err(),
        AuthError::Failed
    );
}

#[test]
fn dynamic_client_is_never_the_issued_id() {
    // T3: a new registration needs an issued ID that is not the entry point.
    let a = Attempt::new(Account::New, HOST, 1455).unwrap();
    for id in [None, Some(""), Some(DYNAMIC_CLIENT), Some("oaiapp%20x"), Some(&*"o".repeat(4097))] {
        assert_eq!(a.finish(&authorize(&a, id)).unwrap_err(), AuthError::RegistrationIncomplete, "{id:?}");
    }
    assert_eq!(a.finish(&authorize(&a, Some(&"o".repeat(4096)))).unwrap().client_id.len(), 4096);
    // Returning: a missing ID keeps ours, a different one (even the entry point) is refused.
    let r = Attempt::new(returning(None), HOST, 1455).unwrap();
    assert_eq!(r.finish(&authorize(&r, None)).unwrap().client_id, ISSUED);
    assert_eq!(r.finish(&authorize(&r, Some(ISSUED))).unwrap().client_id, ISSUED);
    for id in [DYNAMIC_CLIENT, "oaiapp_other"] {
        assert_eq!(r.finish(&authorize(&r, Some(id))).unwrap_err(), AuthError::ClientMismatch);
    }
}

#[test]
fn code_must_be_present_and_plain_and_is_never_printed() {
    let a = Attempt::new(returning(None), HOST, 1455).unwrap();
    let st = get(&params(&a.authorize_url(EP)), "state").unwrap().to_owned();
    for code in ["", "code=", "code=a+b", "code=a%20b", "code=a%0Ab"] {
        assert_eq!(a.finish(&format!("state={st}&{code}")).unwrap_err(), AuthError::Failed, "{code}");
    }
    let secret = "rfct_SECRETcode";
    let cb = a.finish(&format!("state={st}&code={secret}")).unwrap();
    assert_eq!(cb.code.expose(), secret);
    let shown = format!("{cb:?} {a:?}");
    for leak in [secret, &st, a.nonce().expose(), a.verifier().expose()] {
        assert!(!shown.contains(leak), "Debug shows a secret: {shown}");
    }
}
