//! G4-C1 ChatGPT authorize links. No URL is logged, persisted, or returned in diagnostics.
//! AppView executes `OpenSignInPage` synchronously after the state reducer. The reducer owns the
//! generation, current attempt, cancel/timeout lifecycle and one-open flag. Fixture connections
//! never call the production opener, even if their engine sends a valid authorize URL.

use gpui::http_client::Url;
use rf_code_state::{AppState, AttemptId, ExecutionPolicy, Provider, SIGN_IN_URL_MAX, SignInUrl};

/// Safe to inspect: decisions contain neither the URL nor any query value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenUrlDecision {
    Open,
    /// Duplicate, cancelled, ended, expired, or superseded attempt.
    Ignore,
    /// Malformed attempt id or URL outside the ADR 0003 authorize contract.
    Reject,
}

/// Pure decision for `_rf/chatgpt/openUrl {attemptId, url}`. No side effects or state mutation.
/// `current_attempt` must belong to the current ChatGPT sign-in and engine generation.
/// On `Reject`, the caller cancels the attempt and shows a fixed bad-link error, never the URL.
pub(crate) fn decide_chatgpt_open_url(
    current_attempt: Option<&str>,
    already_opened: bool,
    attempt_id: &str,
    raw_url: &str,
) -> OpenUrlDecision {
    if AttemptId::parse(attempt_id).is_none() {
        return OpenUrlDecision::Reject;
    }
    if already_opened || current_attempt != Some(attempt_id) {
        return OpenUrlDecision::Ignore;
    }
    if allowed_authorize_url(raw_url) { OpenUrlDecision::Open } else { OpenUrlDecision::Reject }
}

/// Inject the opener so fake-engine and unit tests cannot launch a real browser. Consume the
/// attempt's one open before calling out, including if the opener fails or unwinds. A rejected
/// URL does not consume it. The caller stores `opened` alongside this exact active attempt.
#[allow(dead_code)] // Explicit-attempt API; AppView's reducer already owns this state.
pub(crate) fn open_chatgpt_url_with(
    current_attempt: Option<&str>,
    opened: &mut bool,
    attempt_id: &str,
    raw_url: &str,
    open: impl FnOnce(&str),
) -> OpenUrlDecision {
    let decision = decide_chatgpt_open_url(current_attempt, *opened, attempt_id, raw_url);
    if decision == OpenUrlDecision::Open {
        *opened = true;
        open(raw_url);
    }
    decision
}

/// Effect of a freshly reduced `Command::OpenSignInPage` only. The state reducer emits that
/// command once, after matching the typed attempt id and current engine generation. AppView runs
/// it synchronously, without queuing/caching it across a cancel or another input. Do not replay
/// this effect or reset/duplicate the reducer's already-consumed `url_seen` flag here.
///
/// C1 fixture policy always discards the page before calling `open`; unknown/disabled login
/// capabilities also cannot invoke it. Non-fixture tests inject a recording closure, never GPUI.
pub(crate) fn open_reduced_sign_in_page_with(
    state: &AppState,
    attempt: &AttemptId,
    url: &SignInUrl,
    open: impl FnOnce(&str),
) -> OpenUrlDecision {
    if !state.can_change_connection()
        || state.signing_in() != Some(Provider::ChatGpt)
        || state.current_login_attempt() != Some(attempt)
    {
        return OpenUrlDecision::Ignore;
    }
    let Some(capability) = state.capabilities().of(Provider::ChatGpt.wire()).filter(|c| c.can_login) else {
        return OpenUrlDecision::Ignore;
    };
    if !allowed_authorize_url(url.expose()) {
        return OpenUrlDecision::Reject;
    }
    if capability.policy == ExecutionPolicy::Fixture {
        return OpenUrlDecision::Ignore;
    }
    open(url.expose());
    OpenUrlDecision::Open
}

fn allowed_authorize_url(raw: &str) -> bool {
    if raw.len() > SIGN_IN_URL_MAX || !SignInUrl::new(raw.to_owned()).is_allowed() {
        return false;
    }
    // The state owns all ADR query/origin rules. Keep the formal parser at the effect boundary
    // as an independent syntax/normalization check, without duplicating that policy here.
    let Ok(url) = Url::parse(raw) else { return false };
    let Some((raw_head, _)) = raw.split_once('?') else { return false };
    let Some((parsed_head, _)) = url.as_str().split_once('?') else { return false };
    raw_head == parsed_head
}

#[cfg(test)]
mod tests {
    use super::*;
    const AUTHORIZE_PATH: &str = "/api/accounts/authorize";
    const REQUIRED: [&str; 10] = [
        "client_id",
        "ext_agent_host_id",
        "response_type",
        "redirect_uri",
        "scope",
        "resource",
        "state",
        "nonce",
        "code_challenge_method",
        "code_challenge",
    ];

    use rf_code_state::{
        Command, EngineEvent, EngineStop, Folder, FolderIdentity, Generation, Input, OpId, ReplyBody, WorkspaceInfo,
    };

    const ATTEMPT: &str = "a_0123456789abcdef0123456789abcdef";
    const OTHER: &str = "a_1123456789abcdef0123456789abcdef";
    // All synthetic, intentionally not a live authentication request.
    const GOOD: &str = "https://auth.openai.com/api/accounts/authorize?client_id=dynamic_agent_client&agent_name_hint=RF%20Code&ext_agent_host_id=urn%3Auuid%3A00000000-0000-4000-8000-000000000000&response_type=code&redirect_uri=http%3A%2F%2F127.0.0.1%3A1455%2Fauth%2Fcallback&scope=openid%20profile%20email%20offline_access%20resource.invoke%20chatgpt.tokens.use.direct&resource=https%3A%2F%2Fapi.openai.com%2Fv1&state=synthetic_state&nonce=synthetic_nonce&code_challenge_method=S256&code_challenge=synthetic_challenge";

    fn decision(url: &str) -> OpenUrlDecision {
        assert_eq!(SignInUrl::new(url.into()).is_allowed(), allowed_authorize_url(url), "URL policy drift");
        decide_chatgpt_open_url(Some(ATTEMPT), false, ATTEMPT, url)
    }

    #[test]
    fn accepts_registration_and_returning_authorize_forms() {
        assert_eq!(decision(GOOD), OpenUrlDecision::Open);
        let returning = GOOD.replace("dynamic_agent_client&agent_name_hint=RF%20Code", "oaiapp_synthetic");
        assert_eq!(decision(&returning), OpenUrlDecision::Open);
        assert_eq!(decision(&format!("{returning}&login_hint=fixture%40example.invalid")), OpenUrlDecision::Open);
    }

    #[test]
    fn rejects_other_hosts() {
        for host in ["example.invalid", "auth.openai.com.evil", "sub.auth.openai.com", "auth-openai.com"] {
            assert_eq!(decision(&GOOD.replacen("auth.openai.com", host, 1)), OpenUrlDecision::Reject);
        }
    }

    #[test]
    fn rejects_origin_and_parser_normalization_bypasses() {
        let cases = [
            GOOD.replacen("https:", "http:", 1),
            GOOD.replacen("https:", "HTTPS:", 1),
            GOOD.replacen("https://", "https:", 1),
            GOOD.replacen("https://", "https:///", 1),
            GOOD.replacen("auth.openai.com", "AUTH.openai.com", 1),
            GOOD.replacen("auth.openai.com", "%61uth.openai.com", 1),
            GOOD.replacen("auth.openai.com", "auth%2eopenai.com", 1),
            GOOD.replacen("auth.openai.com", "auth.openai.com.", 1),
            GOOD.replacen("auth.openai.com", "auth.openai.com:443", 1),
            GOOD.replacen("auth.openai.com", "auth.openai.com:444", 1),
            GOOD.replacen("auth.openai.com", "auth.openai.com:", 1),
            GOOD.replacen("auth.openai.com", "user@auth.openai.com", 1),
            GOOD.replacen("auth.openai.com", "user:pass@auth.openai.com", 1),
            GOOD.replacen("auth.openai.com", "@auth.openai.com", 1),
            GOOD.replacen("auth.openai.com", "auth.openai.com@evil.invalid", 1),
            GOOD.replacen("auth.openai.com", "evil.invalid@auth.openai.com", 1),
            GOOD.replacen("https://", "https:\\\\", 1),
            format!("{GOOD}#fragment"),
            format!("{GOOD}#"),
            format!(" {GOOD}"),
            format!("{GOOD}\n"),
            GOOD.replacen("auth.openai.com", "auth.\topenai.com", 1),
            GOOD.replacen("synthetic_nonce", "a b", 1),
            GOOD.replacen("synthetic_nonce", "a\0b", 1),
            GOOD.replacen("synthetic_nonce", "%0A", 1),
            GOOD.replacen("synthetic_nonce", "%00", 1),
            GOOD.replacen("synthetic_nonce", "%7F", 1),
            GOOD.replacen("synthetic_nonce", "%C2%85", 1),
            GOOD.replacen("synthetic_nonce", "%FF", 1),
            GOOD.replacen("synthetic_nonce", "%", 1),
            GOOD.replacen("synthetic_nonce", "%0", 1),
            GOOD.replacen("synthetic_nonce", "%GG", 1),
        ];
        for (index, url) in cases.iter().enumerate() {
            assert_eq!(decision(url), OpenUrlDecision::Reject, "case {index}");
        }
    }

    #[test]
    fn rejects_wrong_paths_and_encoded_path_bypasses() {
        for path in [
            "/oauth/authorize",
            "/api/accounts/authorize/",
            "/api/accounts/Authorize",
            "/%61pi/accounts/authorize",
            "/api/accounts/%61uthorize",
            "/api/accounts/authorize/../authorize",
            "/api/accounts/x/%2e%2e/authorize",
            "/api//accounts/authorize",
        ] {
            assert_eq!(decision(&GOOD.replacen(AUTHORIZE_PATH, path, 1)), OpenUrlDecision::Reject);
        }
    }

    #[test]
    fn rejects_unknown_duplicate_encoded_and_empty_query_keys() {
        for query in [
            "code=x",
            "access_token=x",
            "id_token_hint=x",
            "prompt=login",
            "unknown=x",
            "state=again",
            "%73tate=x",
            "State=x",
            "=x",
            "login_hint",
            "login_hint=",
            "",
        ] {
            assert_eq!(decision(&format!("{GOOD}&{query}")), OpenUrlDecision::Reject);
        }
        assert_eq!(
            decision(&GOOD.replace("state=synthetic_state", "%73tate=synthetic_state")),
            OpenUrlDecision::Reject
        );
        assert_eq!(decision("https://auth.openai.com/api/accounts/authorize"), OpenUrlDecision::Reject);
    }

    #[test]
    fn requires_all_adr_query_fields_once_and_fixed_values() {
        for required in REQUIRED {
            let mut url = Url::parse(GOOD).unwrap();
            let kept: Vec<_> = url
                .query_pairs()
                .filter(|(key, _)| key != required)
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            url.query_pairs_mut().clear().extend_pairs(kept);
            assert_eq!(decision(url.as_str()), OpenUrlDecision::Reject, "missing {required}");
        }
        for (old, new) in [
            ("response_type=code", "response_type=token"),
            ("code_challenge_method=S256", "code_challenge_method=plain"),
            ("scope=openid", "scope=wrong"),
            ("resource=https", "resource=http"),
            ("agent_name_hint=RF%20Code", "agent_name_hint=Other"),
            ("dynamic_agent_client", "arbitrary_client"),
            ("dynamic_agent_client", "oaiapp_"),
            ("state=synthetic_state", "state="),
            ("nonce=synthetic_nonce", "nonce="),
            ("code_challenge=synthetic_challenge", "code_challenge="),
        ] {
            assert_eq!(decision(&GOOD.replace(old, new)), OpenUrlDecision::Reject);
        }
        assert_eq!(decision(&format!("{GOOD}&login_hint=fixture%40example.invalid")), OpenUrlDecision::Reject);
    }

    #[test]
    fn requires_exact_loopback_callback_and_nonzero_port() {
        let callback = "http://127.0.0.1:1455/auth/callback";
        for bad in [
            "https://127.0.0.1:1455/auth/callback",
            "http://localhost:1455/auth/callback",
            "http://127.0.0.1.evil:1455/auth/callback",
            "http://127.1:1455/auth/callback",
            "http://127.0.0.1:0/auth/callback",
            "http://127.0.0.1:65536/auth/callback",
            "http://127.0.0.1/auth/callback",
            "http://user@127.0.0.1:1455/auth/callback",
            "http://127.0.0.1:1455/auth/callback/",
            "http://127.0.0.1:1455/auth/callback?code=x",
            "http://127.0.0.1:1455/auth/callback#fragment",
            "http://127.0.0.1:1455/auth/x/../callback",
            "http://127.0.0.1:1455/auth/%63allback",
        ] {
            let mut url = Url::parse(GOOD).unwrap();
            let pairs: Vec<_> = url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), if v == callback { bad.to_owned() } else { v.into_owned() }))
                .collect();
            url.query_pairs_mut().clear().extend_pairs(pairs);
            assert_eq!(decision(url.as_str()), OpenUrlDecision::Reject);
        }
        for port in [1, 80, 1455, 65535] {
            let mut url = Url::parse(GOOD).unwrap();
            let callback = format!("http://127.0.0.1:{port}/auth/callback");
            let pairs: Vec<_> = url
                .query_pairs()
                .map(|(k, v)| (k.to_string(), if k == "redirect_uri" { callback.clone() } else { v.into_owned() }))
                .collect();
            url.query_pairs_mut().clear().extend_pairs(pairs);
            assert_eq!(decision(url.as_str()), OpenUrlDecision::Open);
        }
    }

    #[test]
    fn rejects_empty_and_over_budget_urls() {
        assert_eq!(decision(""), OpenUrlDecision::Reject);
        assert_eq!(decision("javascript:alert(1)"), OpenUrlDecision::Reject);
        assert_eq!(decision(&format!("{GOOD}&login_hint={}", "x".repeat(SIGN_IN_URL_MAX))), OpenUrlDecision::Reject);
    }

    #[test]
    fn rejects_bad_attempt_ids_and_ignores_inactive_or_opened_attempts() {
        for bad in [
            "",
            "a_123",
            "A_0123456789abcdef0123456789abcdef",
            "a_0123456789ABCDEF0123456789abcdef",
            "a_0123456789abcdef0123456789abcdeg",
            "a_0123456789abcdef0123456789abcde",
            "a_0123456789abcdef0123456789abcdef0",
            "a_0123456789abcdef0123456789abcde\n",
        ] {
            assert_eq!(decide_chatgpt_open_url(Some(bad), false, bad, GOOD), OpenUrlDecision::Reject);
        }
        assert_eq!(decide_chatgpt_open_url(None, false, ATTEMPT, GOOD), OpenUrlDecision::Ignore);
        assert_eq!(decide_chatgpt_open_url(Some(OTHER), false, ATTEMPT, GOOD), OpenUrlDecision::Ignore);
        assert_eq!(decide_chatgpt_open_url(Some(ATTEMPT), true, ATTEMPT, GOOD), OpenUrlDecision::Ignore);
    }

    #[test]
    fn injected_opener_runs_once_and_never_for_rejected_or_late_notifications() {
        let mut opened = false;
        let mut calls = 0;
        for (current, attempt, url, expected) in [
            (None, ATTEMPT, GOOD, OpenUrlDecision::Ignore),
            (Some(OTHER), ATTEMPT, GOOD, OpenUrlDecision::Ignore),
            (Some(ATTEMPT), "a_bad", GOOD, OpenUrlDecision::Reject),
            (Some(ATTEMPT), ATTEMPT, "https://example.invalid", OpenUrlDecision::Reject),
            (Some(ATTEMPT), ATTEMPT, GOOD, OpenUrlDecision::Open),
            (Some(ATTEMPT), ATTEMPT, GOOD, OpenUrlDecision::Ignore),
        ] {
            assert_eq!(
                open_chatgpt_url_with(current, &mut opened, attempt, url, |passed| {
                    assert!(passed == GOOD); // Avoid including URL values in assertion diagnostics.
                    calls += 1;
                }),
                expected
            );
        }
        assert!(opened);
        assert_eq!(calls, 1);
    }

    #[test]
    fn consumes_before_calling_an_opener_that_unwinds() {
        let mut opened = false;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            open_chatgpt_url_with(Some(ATTEMPT), &mut opened, ATTEMPT, GOOD, |_| panic!("fake opener"));
        }));
        assert!(result.is_err());
        assert!(opened);
        assert_eq!(decide_chatgpt_open_url(Some(ATTEMPT), opened, ATTEMPT, GOOD), OpenUrlDecision::Ignore);
    }

    fn reply(state: &mut AppState, op: OpId, body: ReplyBody) -> Vec<Command> {
        state.reduce(Input::Engine {
            generation: state.generation(),
            event: EngineEvent::Reply { op, result: Ok(body) },
        })
    }

    fn operation(commands: &[Command], pick: impl Fn(&Command) -> Option<OpId>) -> OpId {
        commands.iter().find_map(pick).expect("expected synthetic command")
    }

    /// Real state reducer and synthetic replies only; no files, processes or network.
    fn signing_in_state(policy: ExecutionPolicy) -> AppState {
        let mut state = AppState::new();
        let folder = Folder {
            path: "/Users/example/Projects/Fixture".into(),
            identity: FolderIdentity {
                dev: "1".into(),
                ino: "42".into(),
                birth_sec: "1700000000".into(),
                birth_nsec: 0,
            },
        };
        state.reduce(Input::OpenFolder { folder: folder.clone(), now_ms: 0 });
        let out = state.reduce(Input::SavesFlushed { ok: true });
        let init = operation(&out, |c| match c {
            Command::Initialize { op, .. } => Some(*op),
            _ => None,
        });
        let out = reply(&mut state, init, ReplyBody::Initialized);
        let workspace = operation(&out, |c| match c {
            Command::OpenWorkspace { op, .. } => Some(*op),
            _ => None,
        });
        let out = reply(&mut state, workspace, ReplyBody::WorkspaceOpened(WorkspaceInfo { folder, branch: None }));
        for command in out {
            match command {
                Command::NewSession { op, .. } => {
                    reply(&mut state, op, ReplyBody::SessionCreated { session_id: "fixture".into() });
                }
                Command::ConnectionCapabilities { op, .. } => {
                    reply(
                        &mut state,
                        op,
                        ReplyBody::Capabilities(vec![rf_code_state::KindCapability {
                            kind: Provider::ChatGpt.wire().into(),
                            can_login: true,
                            can_chat: false,
                            policy,
                        }]),
                    );
                }
                Command::ListConnections { op, .. } => {
                    reply(
                        &mut state,
                        op,
                        ReplyBody::Connections {
                            kinds: vec![],
                            active: rf_code_state::ConnectionStatus {
                                seq: 0,
                                kind: None,
                                state: rf_code_state::ConnectionState::None,
                                code: None,
                                model: None,
                                key_hint: None,
                                account: None,
                            },
                        },
                    );
                }
                _ => {}
            }
        }
        let out = state.reduce(Input::SignIn { provider: Provider::ChatGpt, local_id: None });
        let login = operation(&out, |c| match c {
            Command::Login { op, .. } => Some(*op),
            _ => None,
        });
        reply(&mut state, login, ReplyBody::LoginStarted { attempt: AttemptId::parse(ATTEMPT).unwrap() });
        state
    }

    /// Same synchronous reducer -> effect ordering as AppView::apply/apply_batch -> run.
    fn deliver_page(state: &mut AppState, generation: Generation, attempt: &str, url: &str) -> Vec<OpenUrlDecision> {
        let commands = state.reduce(Input::Engine {
            generation,
            event: EngineEvent::OpenUrl {
                attempt: AttemptId::parse(attempt).unwrap(),
                url: SignInUrl::new(url.into()),
            },
        });
        commands
            .into_iter()
            .filter_map(|command| match command {
                Command::OpenSignInPage { attempt, url } => {
                    Some(open_reduced_sign_in_page_with(state, &attempt, &url, |passed| {
                        assert!(passed == GOOD);
                    }))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn reducer_and_opener_accept_once_and_ignore_foreign_or_old_generation_pages() {
        let mut state = signing_in_state(ExecutionPolicy::TextOnly);
        let generation = state.generation();
        assert!(deliver_page(&mut state, Generation(generation.0 + 1), ATTEMPT, GOOD).is_empty());
        assert!(deliver_page(&mut state, generation, OTHER, GOOD).is_empty());
        assert_eq!(deliver_page(&mut state, generation, ATTEMPT, GOOD), vec![OpenUrlDecision::Open]);
        assert!(deliver_page(&mut state, generation, ATTEMPT, GOOD).is_empty());
    }

    #[test]
    fn fixture_command_never_calls_system_opener() {
        let mut state = signing_in_state(ExecutionPolicy::Fixture);
        let generation = state.generation();
        let commands = state.reduce(Input::Engine {
            generation,
            event: EngineEvent::OpenUrl {
                attempt: AttemptId::parse(ATTEMPT).unwrap(),
                url: SignInUrl::new(GOOD.into()),
            },
        });
        let mut pages = 0;
        for command in commands {
            if let Command::OpenSignInPage { attempt, url } = command {
                pages += 1;
                assert_eq!(
                    open_reduced_sign_in_page_with(&state, &attempt, &url, |_| panic!("fixture invoked system opener")),
                    OpenUrlDecision::Ignore,
                );
            }
        }
        assert_eq!(pages, 1);
        assert!(deliver_page(&mut state, generation, ATTEMPT, GOOD).is_empty());
    }

    #[test]
    fn rejected_effect_records_bad_link_and_sends_attempt_bound_cancel() {
        let mut state = signing_in_state(ExecutionPolicy::TextOnly);
        let generation = state.generation();
        let attempt = AttemptId::parse(ATTEMPT).unwrap();
        let malformed = SignInUrl::new(GOOD.replace("scope=openid", "scope=wrong"));
        assert!(!malformed.is_allowed());
        assert_eq!(
            open_reduced_sign_in_page_with(&state, &attempt, &malformed, |_| panic!("bad link opened")),
            OpenUrlDecision::Reject,
        );
        let commands = state.reduce(Input::RejectSignInLink { attempt: attempt.clone() });
        let cancel = commands
            .iter()
            .find_map(|c| match c {
                Command::CancelLogin { op, attempt: id, .. } if id == &attempt => Some(*op),
                _ => None,
            })
            .expect("attempt-bound cancel");
        let failure = Some(&rf_code_state::ConnectionOutcome::Failed {
            action: rf_code_state::ConnectionAction::SignIn(Provider::ChatGpt),
            failure: rf_code_state::ConnectionFailure::BadSignInLink,
        });
        assert_eq!(state.connection_outcome(), failure);
        reply(&mut state, cancel, ReplyBody::LoginCancelled);
        assert_eq!(state.connection_outcome(), failure, "cancel ack must keep the bad-link reason");
        state.reduce(Input::Engine {
            generation,
            event: EngineEvent::LoginEnded {
                provider: Provider::ChatGpt,
                attempt,
                ok: true,
                local_id: Some("fixture".into()),
                code: None,
            },
        });
        assert_eq!(state.connection_outcome(), failure, "late success must keep the bad-link reason");
        assert!(deliver_page(&mut state, generation, ATTEMPT, GOOD).is_empty());
    }

    #[test]
    fn foreign_or_cancelled_attempt_cannot_open_or_reject_the_current_attempt() {
        let mut state = signing_in_state(ExecutionPolicy::TextOnly);
        let foreign = AttemptId::parse(OTHER).unwrap();
        let current = AttemptId::parse(ATTEMPT).unwrap();
        let url = SignInUrl::new(GOOD.into());
        assert_eq!(
            open_reduced_sign_in_page_with(&state, &foreign, &url, |_| panic!("foreign page opened")),
            OpenUrlDecision::Ignore
        );
        assert!(state.reduce(Input::RejectSignInLink { attempt: foreign }).is_empty());
        assert_eq!(state.current_login_attempt(), Some(&current));
        state.reduce(Input::CancelSignIn);
        assert_eq!(state.current_login_attempt(), None);
        assert_eq!(
            open_reduced_sign_in_page_with(&state, &current, &url, |_| panic!("cancelled page opened")),
            OpenUrlDecision::Ignore
        );
        assert!(state.reduce(Input::RejectSignInLink { attempt: current }).is_empty());
    }

    #[test]
    fn shared_policy_and_formal_parser_gate_agree_on_all_byte_mutations() {
        let agree = |raw: &str| {
            assert_eq!(SignInUrl::new(raw.into()).is_allowed(), allowed_authorize_url(raw), "URL policy drift")
        };
        agree(GOOD);
        agree(&GOOD.replace("%20", "+"));
        agree(&GOOD.replace("dynamic_agent_client&agent_name_hint=RF%20Code", "oaiapp_fixture"));
        for byte in 0..=127u8 {
            agree(&GOOD.replace("synthetic_nonce", &char::from(byte).to_string()));
            agree(&GOOD.replace("synthetic_nonce", &format!("%{byte:02X}")));
        }
        for index in 0..GOOD.len() {
            for byte in *b"%:@/#?\\ \t" {
                let mut raw = GOOD.as_bytes().to_vec();
                raw[index] = byte;
                agree(std::str::from_utf8(&raw).unwrap());
            }
        }
    }

    #[test]
    fn late_notifications_after_cancel_end_stop_or_folder_switch_never_open() {
        for termination in 0..4 {
            let mut state = signing_in_state(ExecutionPolicy::TextOnly);
            let generation = state.generation();
            let input = match termination {
                0 => Input::CancelSignIn,
                1 => Input::Engine {
                    generation,
                    event: EngineEvent::LoginEnded {
                        provider: Provider::ChatGpt,
                        attempt: AttemptId::parse(ATTEMPT).unwrap(),
                        ok: false,
                        local_id: None,
                        code: Some("chatgpt_login_timeout".into()),
                    },
                },
                2 => Input::Engine { generation, event: EngineEvent::Stopped(EngineStop::SpawnFailed) },
                _ => Input::OpenFolder {
                    folder: Folder {
                        path: "/Users/example/Projects/Other".into(),
                        identity: FolderIdentity {
                            dev: "1".into(),
                            ino: "43".into(),
                            birth_sec: "1700000000".into(),
                            birth_nsec: 0,
                        },
                    },
                    now_ms: 1,
                },
            };
            state.reduce(input);
            assert!(deliver_page(&mut state, generation, ATTEMPT, GOOD).is_empty(), "termination {termination}");
        }
    }
}
