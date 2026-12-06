//! ADR 0006 §4/§5: what the app is shown of a path, a command or a test name carries no key or token.
//! Every value here is synthetic.

use rf_engine::redact::{redact, MASK};

const SECRETS: &[&str] = &[
    "sk-ant-api03-FAKEfakeFAKEfake0123",
    "sk-proj-0000fake0000fake0000",
    "ghp_FAKE0123456789abcdefFAKE",
    "github_pat_11FAKE0000000000",
    "xoxb-0000-1111-fakefakefake",
    "AKIAFAKEFAKEFAKE0000",
    "AIzaFAKE-fake_FAKE-0000fake",
    "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.fake",
    "0123456789abcdef0123456789abcdef01234567",
    "Zm9vYmFyZm9vYmFyZm9vYmFyZm9vYmFy0000",
];

fn clean(shown: &str, secret: &str) {
    let out = redact(shown);
    assert!(!out.contains(secret), "{secret:?} left in {out:?}");
    assert!(out.contains(MASK), "{out:?}");
}

#[test]
fn known_formats_and_long_runs_are_masked_in_every_place() {
    for s in SECRETS {
        clean(s, s);
        clean(&format!("curl -s https://api.test/v1 -d '{s}'"), s);
        clean(&format!("/work/keys/{s}/config.json"), s);
        clean(&format!("tests::login_with_{s}"), s);
        clean(&format!("tests::login({s})"), s);
    }
}

#[test]
fn values_of_secret_names_are_masked() {
    let v = "hunter2pass";
    for shown in [
        format!("OPENAI_API_KEY={v} cargo run"),
        format!("env GH_TOKEN={v} gh pr list"),
        format!("tool --api-key {v} --verbose"),
        format!("tool --api-key={v}"),
        format!("tool --password {v}"),
        format!("curl -H 'Authorization: Bearer {v}' https://api.test"),
        format!("curl -H \"X-Api-Key: {v}\" https://api.test"),
        format!("curl 'https://api.test/x?a=1&access_token={v}&b=2'"),
        format!("git clone https://user:{v}@git.test/repo.git"),
        format!("/tmp/run?secret={v}"),
        format!("mysql --user=root --password={v} db"),
        format!("export TOKEN=\"{v}\""),
        format!("OPENAI_API_KEY='{v}' npm start"),
        format!("TOKEN= {v} run"),
        format!("TOKEN = {v}"),
        format!("{{\"api_key\": \"{v}\"}}"),
        format!("{{\"api_key\":\"{v}\",\"n\":1}}"),
        format!("X_API_KEY:{v}"),
        format!("https://app.test/cb#token={v}"),
        format!("https://app.test/cb#a=1&access_token={v}"),
        format!("curl -H 'Authorization: Basic {v}' https://api.test"),
        format!("export TOKEN=$'{v}'"),
        format!("sh -c \"export TOKEN=\\\"{v}\\\"\""),
        format!("echo '{{\\\"api_key\\\": \\\"{v}\\\"}}'"),
        format!("{{\"token\": {{\"value\":\"{v}\"}}}}"),
        format!("{{\"credentials\": {{\"id\": {{\"secret\": \"{v}\"}}}}}}"),
        format!("curl -u admin:{v} https://api.test"),
        format!("curl --user admin:{v} https://api.test"),
        format!("tool --auth {v}"),
        format!("tool --pass {v}"),
        format!("x --pw {v}"),
        format!("curl --user=admin:{v} https://api.test"),
        format!("password {v} : x"),
        format!("--token {v} :"),
        format!("--token {v} : run"),
        format!("TOKEN= {v} :x"),
        format!("Authorization: {v} : y"),
        format!("password: '{v}' : 1"),
        format!("api_key {v}\n: next"),
        format!("{{\"token\": \"{v}\":1}}"),
        format!("TOKEN={{{v}}}:x"),
        format!("{{\"token\": {{\"a\": \"}}\", \"b\": \"{v}\"}}}}"),
        format!("{{\"token\": [\"]\", \"{v}\"]}}"),
        format!("{{\"token\": {{\"a\": \"x}}]y\", \"b\": \"{v}\"}}}}"),
        format!("{{\"token\": {{\"a\": \"it's }}\", \"b\": \"{v}\"}}}}"),
        format!("{{\"token\": {{\"a\": \"q\\\"}}\", \"b\": \"{v}\"}}}}"),
        format!("echo '{{\\\"token\\\": {{\\\"a\\\": \\\"}}\\\", \\\"b\\\": \\\"{v}\\\"}}}}'"),
        format!("curl --user=admin:pw-auth {v}"),
        format!("{{\"token\": {{\"a\": 'x}}', \"b\": \"{v}\"}}}}"),
        format!("{{\"token\": {{\"a\": \"x\\\\\", \"b\": \"}}\", \"c\": \"{v}\"}}}}"),
        format!("--api-key {{}}, \"{v}\": 1"),
        format!("{{\"token\": {{\"a\": 1}}}} '{{\\\"token\\\": {{\\\"a\\\": \\\"}}\\\", \\\"b\\\": \\\"{v}\\\"}}}}'"),
        format!("curl -u\npassword: {v}"),
        format!("--password {{{v}}}:z"),
        format!("password: {{{v} : 1}}"),
        format!("{{\"password\": {{\"{v}\": 1}}}}"),
        format!("{{\"token\":{{\"a\":1,\"b\":\"{v}\"}}}}"),
        format!("{{\"token\": [\"a\", \"{v}\"]}}"),
        format!("{{\"token\": {{\"a\": [1, 2], \"b\": {{\"c\": 3}}, \"d\": \"{v}\"}}}}"),
        format!("--api-key KEY {v}"),
        format!("tool --pwd={v}"),
        format!("openssl enc --pass-in {v}"),
    ] {
        clean(&shown, v);
    }
}

#[test]
fn the_rest_stays_as_it_was() {
    let out = redact("curl -H 'Authorization: Bearer abc123def' 'https://api.test/x?a=1&token=t0k&b=2'");
    assert_eq!(out, format!("curl -H 'Authorization: {MASK} {MASK}' 'https://api.test/x?a=1&token={MASK}&b=2'"));
    for plain in [
        "cargo test --test cli -- --exact stdio_main",
        "src/provider/claude_code/stream.rs",
        "Sources/RFCodeUI/Thread/WorkTable.swift",
        "/work/project/src/tokenizer.rs src/main.rs",
        "tests::keychain_reads_nothing",
        "git log --oneline -5 && ls -la",
        "npm test -- --runInBand",
        "RUST_LOG=debug cargo run",
        "",
        "  spaced  out  ",
        "한글 경로/파일.txt",
        "d41d8cd98f00b204e9800998ecf8427e.txt",
        "RFCodeUITests.testMigrationOfPresetsSavedIn2026Builds",
        "testMigrationOfPresetsSavedIn2026Builds",
        "tests::e17b_preset_by_id_is_saved_without_its_address_v2",
        "disk-usage-of-the-whole-task-runner",
        "cargo test -p rf-engine --test redact -- --exact basic_flow",
        "curl -u admin https://api.test/basic",
        "curl --user=admin: --netrc https://api.test",
        "git log --author bob -- src/passes.rs",
        "{\"name\": {\"first\": \"a\"}}",
    ] {
        assert_eq!(redact(plain), plain);
    }
}

#[test]
fn long_inputs_take_linear_time() {
    let mib = 1 << 20;
    for unit in ["a", "sk-", "a_", "x=", "a/", "Ab1-", "ghp_x", "sk-aaaaaaaaaaaa "] {
        let s = unit.repeat(mib / unit.len());
        let t = std::time::Instant::now();
        let out = redact(&s);
        let took = t.elapsed();
        // 1 s for an optimised build; an unoptimised one is several times slower but still linear.
        let limit = std::time::Duration::from_secs(if cfg!(debug_assertions) { 8 } else { 1 });
        assert!(took < limit, "{unit:?}: {took:?}");
        assert!(!out.is_empty());
    }
}

#[test]
fn nested_user_info_does_not_grow_the_stack() {
    let run = || {
        for unit in ["x://@", "a://b@", "s://u:p@h/"] {
            let out = redact(&unit.repeat(200_000));
            assert!(out.len() <= 64 * 1024 + 64 * 1024 / unit.len() * MASK.len(), "{unit}");
        }
        // One word made of only user info parts, below the input cap: every part is masked.
        let w = "a://b@".repeat(10_000);
        assert_eq!(redact(&w), format!("a://{MASK}@").repeat(10_000));
    };
    std::thread::Builder::new().stack_size(2 << 20).spawn(run).unwrap().join().unwrap();
}

#[test]
fn input_is_read_up_to_its_cap_on_a_char_boundary() {
    let s = "한".repeat(30_000);
    let out = redact(&s);
    assert!(out.len() <= rf_engine::redact::MAX_INPUT_BYTES && s.starts_with(&out));
    assert_eq!(out.len(), rf_engine::redact::MAX_INPUT_BYTES / 3 * 3);
}

#[test]
fn an_object_after_a_secret_name_is_masked_to_its_close_only() {
    let s = r#"{"token": {"a": [1], "b": {"c": 2}}, "name": "plain-value", "n": [3]}"#;
    let want = r#"{"token": {"[redacted]": [[redacted]], "[redacted]": {"[redacted]": [redacted]}}, "name": "plain-value", "n": [3]}"#;
    assert_eq!(redact(s), want);
    assert_eq!(redact("a } ] b {c} [d]"), "a } ] b {c} [d]", "stray closes outside a secret do nothing");
    let s = r#"{"token": {"a": "}", "b": 2}, "name": "plain-value"}"#;
    assert!(redact(s).ends_with(r#"}, "name": "plain-value"}"#), "{}", redact(s));
}
