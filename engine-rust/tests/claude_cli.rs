// Claude Agent step 2 with a fake `claude` shell script (no real CLI, no network). Unix only for now.
#![cfg(unix)]

use rf_engine::provider::claude_agent::cli::{detect, parse_version, ApiKey, Cli, CliError, Run};
use rf_engine::provider::claude_agent::Stream;
use rf_engine::provider::{Delta, StreamError};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncReadExt;

const KEY: &str = "sk-ant-test-0000";

fn key() -> ApiKey {
    ApiKey::new(KEY.into()).unwrap()
}

/// A fresh, reused directory with a fake `claude` running `script` (`$D` is the directory).
fn fake(name: &str, script: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rf-fake-claude-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config")).unwrap();
    let bin = dir.join("claude");
    std::fs::write(&bin, format!("#!/bin/sh\nD='{}'\n{script}\n", dir.display())).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

const VERSION: &str = r#"if [ "$1" = "--version" ]; then echo "2.1.0 (Claude Code)"; exit 0; fi"#;
const TEXT: &str = r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}}"#;
const RESULT: &str = r#"{"type":"result","subtype":"success","is_error":false,"result":"x"}"#;

async fn cli(dir: &Path) -> Cli {
    detect(None, Some(dir.as_os_str().to_owned())).await.unwrap()
}

/// Reads the run to EOF (10 s at most) through the decoder.
async fn decode(run: &mut Run) -> (Result<(), StreamError>, Vec<Delta>) {
    let (mut s, mut out, mut buf) = (Stream::new(), vec![], [0u8; 7]);
    let read = async {
        loop {
            match run.stdout.read(&mut buf).await.unwrap() {
                0 => return s.finish(),
                n => s.push(&buf[..n], &mut out)?,
            }
        }
    };
    (tokio::time::timeout(Duration::from_secs(10), read).await.expect("run ended"), out)
}

#[tokio::test(flavor = "current_thread")]
async fn detect_finds_checks_and_refuses() {
    let ok = fake("ok", VERSION);
    let found = Cli { path: ok.join("claude"), version: (2, 1, 0) };
    assert_eq!(cli(&ok).await, found);
    assert_eq!(detect(Some(&ok.join("claude")), None).await, Ok(found));
    // Not installed: no PATH, a relative dir or file (it exists: cargo runs in the crate), a missing file.
    assert_eq!(detect(None, None).await, Err(CliError::NotInstalled));
    assert_eq!(detect(None, Some("rel/dir".into())).await, Err(CliError::NotInstalled));
    assert!(Path::new("tests/claude_cli.rs").is_file());
    assert_eq!(detect(Some(Path::new("tests/claude_cli.rs")), None).await, Err(CliError::NotInstalled));
    assert_eq!(detect(Some(&ok.join("none")), None).await, Err(CliError::NotInstalled));
    let old = fake("old", r#"echo "1.0.99 (Claude Code)""#);
    assert_eq!(detect(None, Some(old.into())).await, Err(CliError::TooOld));
    let junk = fake("junk", "echo 'SECRET /Users/x'; exit 3");
    assert_eq!(detect(None, Some(junk.into())).await, Err(CliError::NoVersion));
    let hang = fake("hang", "exec sleep 30");
    let t = std::time::Instant::now();
    assert_eq!(detect(None, Some(hang.into())).await, Err(CliError::NoVersion));
    assert!(t.elapsed() < Duration::from_secs(8));
}

#[test]
fn versions_and_keys() {
    assert_eq!(parse_version("2.0.0 (Claude Code)\n"), Some((2, 0, 0)));
    assert_eq!(parse_version("10.20.30"), Some((10, 20, 30)));
    for bad in ["", "2.0", "2.0.0.1", "v2.0.0", "2.x.0", "Claude 2.0.0"] {
        assert_eq!(parse_version(bad), None, "{bad}");
    }
    for bad in ["", "a b", "a\nANTHROPIC_AUTH_TOKEN=x", "a\0", "키", &"k".repeat(513)] {
        assert!(ApiKey::new(bad.into()).is_none(), "{bad:?}");
    }
    assert!(ApiKey::new("k".repeat(512)).is_some());
    assert_eq!(format!("{:?}", key()), "ApiKey(***)");
}

/// The fence: only the API key, our config dir, bare mode, no tools; the prompt over stdin.
#[tokio::test(flavor = "current_thread")]
async fn run_streams_with_the_key_only() {
    std::env::set_var("ANTHROPIC_AUTH_TOKEN", "SECRET-token");
    std::env::set_var("CLAUDE_CODE_OAUTH_TOKEN", "SECRET-oauth");
    let dir = fake(
        "run",
        &format!(
            "{VERSION}\nenv > \"$D/env\"; printf '%s\\n' \"$@\" > \"$D/args\"; pwd > \"$D/cwd\"; cat > \"$D/stdin\"\n\
             echo 'SECRET on stderr' >&2\necho '{TEXT}'; sleep 0.1; echo '{TEXT}'; echo '{RESULT}'"
        ),
    );
    let c = cli(&dir).await;
    let mut run = Run::start(&c, &key(), "SECRET prompt".into(), &dir.join("config"), &dir).unwrap();
    let (end, out) = decode(&mut run).await;
    assert_eq!(end, Ok(()));
    let hi = Delta::Text("hi".into());
    assert_eq!(out, vec![hi.clone(), hi, Delta::Finish("stop".into()), Delta::Done]);
    run.kill().await;
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
    let mut env: Vec<String> = read("env").lines().map(|l| l.split('=').next().unwrap().to_owned()).collect();
    env.retain(|v| !matches!(v.as_str(), "PWD" | "SHLVL" | "_" | "OLDPWD"));
    env.sort();
    assert_eq!(env, ["ANTHROPIC_API_KEY", "CLAUDE_CONFIG_DIR", "HOME", "PATH"]);
    assert!(read("env").contains(&format!("ANTHROPIC_API_KEY={KEY}\n")));
    assert!(read("env").contains(&format!("CLAUDE_CONFIG_DIR={}\n", dir.join("config").display())));
    let args = read("args");
    let want = "--bare\n-p\n--output-format\nstream-json\n--verbose\n--include-partial-messages\n\
                --no-session-persistence\n--tools\n\n--disallowedTools\n*\n--strict-mcp-config\n--max-turns\n1\n";
    assert_eq!(args, want);
    assert_eq!(read("stdin"), "SECRET prompt");
    assert_eq!(Path::new(read("cwd").trim()).canonicalize().unwrap(), dir.canonicalize().unwrap());
}

/// Heartbeats from the fake stop growing once it is gone.
fn beats(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("beat")).map(|s| s.len()).unwrap_or(0)
}

async fn stopped(dir: &Path) -> bool {
    tokio::time::sleep(Duration::from_millis(300)).await;
    let a = beats(dir);
    tokio::time::sleep(Duration::from_millis(500)).await;
    a == beats(dir)
}

const BEAT: &str = "while :; do echo . >> \"$D/beat\"; sleep 0.05; done";

#[tokio::test(flavor = "current_thread")]
async fn cancel_drops_and_kill_reaps() {
    for how in ["drop", "kill"] {
        let dir = fake(how, &format!("{VERSION}\necho '{TEXT}'\n{BEAT}"));
        let c = cli(&dir).await;
        let mut run = Run::start(&c, &key(), "x".into(), &dir.join("config"), &dir).unwrap();
        let mut line = [0u8; 1];
        run.stdout.read_exact(&mut line).await.unwrap();
        assert!(!stopped(&dir).await, "{how}: alive before");
        let pid = run.id().unwrap();
        if how == "drop" {
            drop(run);
        } else {
            run.kill().await;
            // Gone and reaped: not even a zombie is left.
            let ps = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&ps.stdout).trim(), "", "kill: reaped");
        }
        assert!(stopped(&dir).await, "{how}: stopped");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn crash_is_truncated_and_a_deaf_cli_does_not_stall() {
    let dir = fake("crash", &format!("{VERSION}\necho '{TEXT}'; exit 1"));
    let mut run = Run::start(&cli(&dir).await, &key(), "x".into(), &dir.join("config"), &dir).unwrap();
    assert_eq!(decode(&mut run).await, (Err(StreamError::Truncated), vec![Delta::Text("hi".into())]));
    // Never reads stdin; a prompt far over the pipe buffer must not block start or the answer.
    let dir = fake("deaf", &format!("{VERSION}\nexec 0<&-\necho '{RESULT}'"));
    let mut run = Run::start(&cli(&dir).await, &key(), "p".repeat(1 << 20), &dir.join("config"), &dir).unwrap();
    assert_eq!(decode(&mut run).await.0, Ok(()));
    let missing = Cli { path: dir.join("gone"), version: (2, 1, 0) };
    assert_eq!(Run::start(&missing, &key(), "x".into(), &dir, &dir).err(), Some(CliError::Unstartable));
}
