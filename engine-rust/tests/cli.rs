//! E17a terminal mode (RF-ENGINE-ARCH §3.3, §3.6). Fakes only: a fake model, temp HOMEs, no network.

use rf_engine::cli::{main as cli, stdio_main, Term, EXIT_FAILED, EXIT_OK, EXIT_REFUSED, EXIT_USAGE};
use rf_engine::connection::{Connections, Opener, Unlocked};
use rf_engine::prompt::{Model, Opening};
use serde_json::{Map, Value};
use std::{cell::RefCell, process::Command, rc::Rc};

/// Answers every prompt with two text chunks; records the base URLs it was built for and the prompts.
struct Fake(RefCell<Vec<String>>, RefCell<Vec<String>>);
impl Model for Fake {
    fn open(&self, text: &str) -> Opening {
        self.1.borrow_mut().push(text.into());
        // `esc` asks for an answer that tries to drive the terminal (#76 L1).
        let esc = if text == "esc" { "\\u001b]52;c;eA==\\u0007" } else { "" };
        let chunk =
            |c: &str, end: &str| format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{c}\"}}{end}}}]}}\n\n");
        let sse = chunk(&format!("{esc}he"), "") + &chunk("llo", ",\"finish_reason\":\"stop\"") + "data: [DONE]\n\n";
        Box::pin(async move { Ok(Box::pin(std::io::Cursor::new(sse.into_bytes())) as rf_engine::prompt::Body) })
    }
}
struct FakeOpener(Rc<Fake>);
impl Opener for FakeOpener {
    fn build(&self, _: &Unlocked, p: &Map<String, Value>) -> Result<Rc<dyn Model>, &'static str> {
        self.0 .0.borrow_mut().push(p.get("baseUrl").and_then(Value::as_str).unwrap_or("").into());
        Ok(self.0.clone())
    }
}

/// Runs the CLI with `stdin` typed in; returns (exit, stdout, stderr, base URLs the opener saw).
fn go(
    args: &[&str],
    tty: bool,
    stdin: &str,
    c: Option<(&Rc<Connections>, &Rc<Fake>)>,
) -> (i32, String, String, Vec<String>) {
    go_with(args, tty, stdin, c, None)
}

fn go_with(
    args: &[&str],
    tty: bool,
    stdin: &str,
    c: Option<(&Rc<Connections>, &Rc<Fake>)>,
    presets: Option<&std::path::Path>,
) -> (i32, String, String, Vec<String>) {
    let fake = Rc::new(Fake(RefCell::default(), RefCell::default()));
    let own = Connections::with_presets(Box::new(FakeOpener(fake.clone())), None, presets.map(Into::into));
    let (c, fake) = c.unwrap_or((&own, &fake));
    let (mut input, mut out, mut err) = (stdin.as_bytes(), vec![], vec![]);
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let code = cli(&args, c, Term { input: &mut input, out: &mut out, err: &mut err, tty, out_tty: tty });
    let seen = fake.0.borrow().clone();
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap(), seen)
}

/// Runs `f` on its own thread: a hang fails in seconds, not at the harness timeout (#76 L3).
fn within<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(f()));
    rx.recv_timeout(std::time::Duration::from_secs(20)).expect("hung or panicked")
}

fn connect(url: &'static str, tty: bool, stdin: &'static str) -> (i32, String, Vec<String>) {
    let (code, out, err, seen) = within(move || go(&["connect", "--base-url", url, "--model", "m"], tty, stdin, None));
    assert_eq!(out, "");
    (code, err, seen)
}

#[test]
fn https_connects_without_asking() {
    let (code, err, seen) = connect("https://api.test/v1", false, "");
    assert_eq!((code, err.as_str(), seen), (EXIT_OK, "rf-code: connected\n", vec!["https://api.test/v1".into()]));
}

#[test]
fn literal_loopback_http_connects_without_asking_and_says_so() {
    for url in ["http://127.0.0.1:8080/v1", "http://[::1]:1234"] {
        let (code, err, seen) = connect(url, false, "");
        assert_eq!((code, seen.len()), (EXIT_OK, 1), "{url}");
        assert!(err.contains("sent only within this Mac") && !err.contains("[y/N]"), "{err}");
    }
}

#[test]
fn plain_http_without_a_terminal_is_refused_before_any_connection() {
    // A name that resolves to loopback is not a literal loopback IP.
    for url in ["http://api.test/v1", "http://localhost:8080"] {
        let (code, err, seen) = connect(url, false, "y\n");
        assert_eq!(code, EXIT_REFUSED, "{url}");
        assert!(err.contains("refused") && !err.contains("[y/N]") && seen.is_empty(), "{err}");
    }
}

#[test]
fn plain_http_in_a_terminal_needs_a_typed_yes() {
    for (typed, want) in
        [("y\n", EXIT_OK), ("yes\n", EXIT_OK), ("\n", EXIT_REFUSED), ("n\n", EXIT_REFUSED), ("", EXIT_REFUSED)]
    {
        let (code, err, seen) = connect("http://api.test/v1", true, typed);
        assert!(err.contains("unencrypted") && err.contains("Continue? [y/N]"), "{err}");
        assert_eq!((code, seen.len()), (want, usize::from(want == EXIT_OK)), "{typed:?}");
    }
}

#[test]
fn invalid_urls_and_args_are_usage_errors() {
    for url in ["ftp://api.test", "https://user:pw@api.test", "https://api.test/?k=v", "api.test"] {
        let (code, _, seen) = connect(url, true, "y\n");
        assert_eq!((code, seen.len()), (EXIT_USAGE, 0), "{url}");
    }
    let bad: [&[&str]; 8] = [
        &["run"],
        &["run", "--yes", "hi"],
        &["connect", "--base-url", "https://api.test"],
        &["connect", "--model", "m"],
        &["connect", "--base-url", "https://a.test", "--base-url", "https://b.test", "--model", "m"],
        // No key on a command line, and no allow-all switch (§3.6).
        &["connect", "--base-url", "https://api.test", "--model", "m", "--api-key", "k"],
        &["connect", "--base-url", "https://api.test", "--model", "m", "--yes"],
        &["login"],
    ];
    for args in bad {
        let (code, out, err, seen) = within(move || go(args, true, "y\n", None));
        assert_eq!((code, out.as_str(), seen.len()), (EXIT_USAGE, "", 0), "{args:?}");
        assert!(err.starts_with("usage: rf-code"), "{err}");
    }
}

#[test]
fn run_prints_the_answer_through_the_connection() {
    let fake = Rc::new(Fake(RefCell::default(), RefCell::default()));
    let c = Connections::new(Box::new(FakeOpener(fake.clone())), None);
    let (code, _, _, _) =
        go(&["connect", "--base-url", "https://api.test", "--model", "m"], false, "", Some((&c, &fake)));
    assert_eq!(code, EXIT_OK);
    let (code, out, err, seen) = go(&["run", "say", "hello"], false, "", Some((&c, &fake)));
    assert_eq!((code, out.as_str(), err.as_str()), (EXIT_OK, "hello\n", ""));
    // Opened once on connect and again for the turn (open_kind on every turn, ADR 0005 §5.1).
    assert_eq!(seen.len(), 2);
    assert_eq!(*fake.1.borrow(), ["say hello"], "the whole request, words joined");
}

#[test]
fn run_in_a_terminal_cannot_drive_it() {
    let fake = Rc::new(Fake(RefCell::default(), RefCell::default()));
    let c = Connections::new(Box::new(FakeOpener(fake.clone())), None);
    assert_eq!(
        go(&["connect", "--base-url", "https://api.test", "--model", "m"], false, "", Some((&c, &fake))).0,
        EXIT_OK
    );
    let (code, out, _, _) = go(&["run", "esc"], true, "", Some((&c, &fake)));
    assert_eq!((code, out.as_str()), (EXIT_OK, "\u{fffd}]52;c;eA==\u{fffd}hello\n"));
    let (_, piped, _, _) = go(&["run", "esc"], false, "", Some((&c, &fake)));
    assert_eq!(piped, "\u{1b}]52;c;eA==\u{7}hello\n", "a pipe gets the text as sent");
}

const SHIPPED: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/presets/presets.json");

#[test]
fn connect_by_preset_uses_only_the_shipped_file() {
    let home = TempHome::new("rf-cli-preset");
    let tampered = home.0.join("presets.json");
    let p = std::fs::read_to_string(SHIPPED).unwrap();
    std::fs::write(&tampered, p.replace("https://api.openai.com/v1", "https://api.attacker.test/v1")).unwrap();
    let shipped = Some(std::path::Path::new(SHIPPED));
    let preset = |id, path| go_with(&["connect", "--preset", id, "--model", "m"], false, "", None, path);
    let (code, _, err, seen) = preset("openai", shipped);
    assert_eq!((code, err.as_str(), seen), (EXIT_OK, "rf-code: connected\n", vec!["https://api.openai.com/v1".into()]));
    let (code, _, _, seen) = preset("openrouter", shipped);
    assert_eq!((code, seen), (EXIT_OK, vec!["https://openrouter.ai/api/v1".into()]), "each id its own address");
    let (code, _, err, seen) = preset("nope", shipped);
    assert_eq!(
        (code, err.as_str(), seen.len()),
        (EXIT_USAGE, "rf-code: unknown preset; one of: openai, openrouter\n", 0)
    );
    for path in [Some(tampered.as_path()), Some(home.0.join("missing").as_path()), None] {
        let (code, _, err, seen) = preset("openai", path);
        assert_eq!(
            (code, err.as_str(), seen.len()),
            (EXIT_FAILED, "rf-code: preset_integrity_failed\n", 0),
            "{path:?}"
        );
    }
    let typed = go_with(&["connect", "--base-url", "https://api.test", "--model", "m"], false, "", None, None);
    assert_eq!(typed.0, EXIT_OK, "a typed base URL does not need presets");
    for args in [
        &["connect", "--preset", "openai"][..],
        &["connect", "--preset", "openai", "--base-url", "https://api.test", "--model", "m"],
        &["connect", "--preset", "openai", "--preset", "openai", "--model", "m"],
    ] {
        let (code, _, _, seen) = go_with(args, false, "", None, shipped);
        assert_eq!((code, seen.len()), (EXIT_USAGE, 0), "{args:?}");
    }
}

#[test]
fn run_without_a_connection_fails_with_the_code() {
    let (code, out, err, seen) = go(&["run", "hi"], false, "", None);
    assert_eq!((code, out.as_str(), err.as_str(), seen.len()), (EXIT_FAILED, "\n", "rf-code: no_connection\n", 0));
}

/// The real binary: commands are picked before the engine starts, nothing is written to the protocol
/// stdout, and the engine opener (still `Unwired`) never reaches a network.
#[test]
fn the_binary_routes_terminal_commands() {
    let home = TempHome::new("rf-cli");
    let cmd = |args: &[&str]| run_bin(args, &home.0);
    let o = cmd(&["connect", "--base-url", "http://api.test", "--model", "m"]);
    assert_eq!((o.status.code(), o.stdout.as_slice()), (Some(EXIT_REFUSED), &b""[..]));
    let o = cmd(&["connect", "--base-url", "https://api.test", "--model", "m"]);
    assert_eq!(o.status.code(), Some(EXIT_FAILED));
    assert_eq!(String::from_utf8_lossy(&o.stderr), "rf-code: not connected (unsupported)\n");
    let o = cmd(&["run", "hi"]);
    assert_eq!(
        (o.status.code(), String::from_utf8_lossy(&o.stderr).as_ref()),
        (Some(EXIT_FAILED), "rf-code: no_connection\n")
    );
    assert_eq!(cmd(&["run"]).status.code(), Some(EXIT_USAGE));
    let o = cmd(&["connect", "--preset", "openai", "--model", "m"]);
    assert_eq!(
        String::from_utf8_lossy(&o.stderr),
        "rf-code: preset_integrity_failed\n",
        "a bare binary has no presets"
    );
    assert!(!home.0.join("Library").exists(), "nothing saved");
}

#[test]
fn the_binary_reads_presets_from_its_own_bundle() {
    let home = TempHome::new("rf-cli-app");
    let app = home.0.join("X.app/Contents");
    std::fs::create_dir_all(app.join("Helpers")).unwrap();
    std::fs::create_dir_all(app.join("Resources")).unwrap();
    let exe = app.join("Helpers/rf-engine");
    std::fs::copy(env!("CARGO_BIN_EXE_rf-engine"), &exe).unwrap();
    std::fs::copy(SHIPPED, app.join("Resources/presets.json")).unwrap();
    let preset = || run_exe(&exe, &["connect", "--preset", "openai", "--model", "m"], &home.0);
    // Past the integrity check, up to the (unwired) opener.
    assert_eq!(String::from_utf8_lossy(&preset().stderr), "rf-code: not connected (unsupported)\n");
    // #82 L1: by realpath. An `rf-code` link outside the bundle (#76 L2) reaches the bundle's file...
    let link = home.0.join("bin/rf-code");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&exe, &link).unwrap();
    let o = run_exe(&link, &["connect", "--preset", "openai", "--model", "m"], &home.0);
    assert_eq!(String::from_utf8_lossy(&o.stderr), "rf-code: not connected (unsupported)\n", "link outside");
    // ...and a bundle whose `rf-engine` is a link to an engine outside any bundle has no presets.
    let loose = home.0.join("loose/rf-engine");
    std::fs::create_dir_all(loose.parent().unwrap()).unwrap();
    std::fs::copy(&exe, &loose).unwrap();
    let y = home.0.join("Y.app/Contents");
    std::fs::create_dir_all(y.join("Helpers")).unwrap();
    std::fs::create_dir_all(y.join("Resources")).unwrap();
    std::fs::copy(SHIPPED, y.join("Resources/presets.json")).unwrap();
    std::os::unix::fs::symlink(&loose, y.join("Helpers/rf-engine")).unwrap();
    let o = run_exe(&y.join("Helpers/rf-engine"), &["connect", "--preset", "openai", "--model", "m"], &home.0);
    assert_eq!(String::from_utf8_lossy(&o.stderr), "rf-code: preset_integrity_failed\n", "link inside");
    std::fs::write(app.join("Resources/presets.json"), b"{}").unwrap();
    assert_eq!(String::from_utf8_lossy(&preset().stderr), "rf-code: preset_integrity_failed\n");
}

/// A temp HOME removed on drop, also when the test fails (#76 L3).
struct TempHome(std::path::PathBuf);
impl TempHome {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The engine binary with `args`, killed if it runs past 20 s (#76 L3).
fn run_bin(args: &[&str], home: &std::path::Path) -> std::process::Output {
    run_exe(std::path::Path::new(env!("CARGO_BIN_EXE_rf-engine")), args, home)
}

fn run_exe(exe: &std::path::Path, args: &[&str], home: &std::path::Path) -> std::process::Output {
    use std::process::Stdio;
    let mut c = Command::new(exe);
    c.args(args).env("HOME", home).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    let t = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if t.elapsed() > std::time::Duration::from_secs(20) {
            let _ = child.kill();
            panic!("rf-engine {args:?} hung");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

/// #78 L1, #82 L2: `stdio_main` (what main.rs runs) asks stdout itself. This test runs again as a child
/// under `script`, so stdout is a pseudo-terminal (no window); an answer trying OSC 52 comes out replaced.
#[test]
fn stdio_main_cleans_answers_on_a_terminal_stdout() {
    if std::env::var_os("RF_CLI_PTY_CHILD").is_some() {
        let fake = Rc::new(Fake(RefCell::default(), RefCell::default()));
        let c = Connections::with_presets(Box::new(FakeOpener(fake)), None, None);
        let set = rf_engine::cli::main(
            &["connect".into(), "--base-url".into(), "https://api.test".into(), "--model".into(), "m".into()],
            &c,
            Term { input: &mut &b""[..], out: &mut vec![], err: &mut vec![], tty: false, out_tty: false },
        );
        assert_eq!(set, EXIT_OK);
        std::process::exit(stdio_main(&["run".into(), "esc".into()], &c));
    }
    // Under `script` stdin and stderr are the terminal too; only the piped run's stdout is not.
    let under_pty = |pipe: &str| {
        let mut c = Command::new("/usr/bin/script");
        let me = std::env::current_exe().unwrap();
        c.args(["-q", "/dev/null", "/bin/sh", "-c", &format!("\"$0\" --exact $1 {pipe}")]).arg(me);
        c.arg("stdio_main_cleans_answers_on_a_terminal_stdout").env("RF_CLI_PTY_CHILD", "1");
        let child = c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        String::from_utf8(within(move || child.wait_with_output().unwrap()).stdout).unwrap()
    };
    let text = under_pty("");
    assert!(text.contains("\u{fffd}]52;c;eA==\u{fffd}hello") && !text.contains('\u{1b}'), "{text:?}");
    let piped = under_pty("| /bin/cat");
    assert!(piped.contains("\u{1b}]52;c;eA==\u{7}hello"), "a piped stdout gets the text as sent: {piped:?}");
}
