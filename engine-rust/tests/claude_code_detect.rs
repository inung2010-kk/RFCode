//! ADR-0002 T1 and §5.3 with a fake `claude`: a tiny Mach-O compiled here from `FAKE`. It never runs
//! the real Claude Code. Its behaviour comes from files beside it: `<exe>.out` is printed,
//! `<exe>.code` is the exit code, `<exe>.sleep` makes it hang, `<exe>.log` records argv and env.
#![cfg(unix)]

use rf_engine::provider::claude_code::detect::{check, detect, version, DetectError as E, Version, MIN_VERSION};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const FAKE: &str = r#"
use std::io::Write;
fn main() {
    let me = std::env::current_exe().unwrap();
    let side = |ext: &str| std::fs::read_to_string(format!("{}.{ext}", me.display())).ok();
    let mut log = String::new();
    for a in std::env::args().skip(1) { log += &format!("arg {a}\n"); }
    for (k, v) in std::env::vars() { log += &format!("env {k}={v}\n"); }
    log += &format!("cwd {}\n", std::env::current_dir().unwrap().display());
    std::fs::write(format!("{}.log", me.display()), log).unwrap();
    if side("sleep").is_some() { std::thread::sleep(std::time::Duration::from_secs(30)); }
    std::io::stdout().write_all(side("out").unwrap_or_default().as_bytes()).unwrap();
    std::process::exit(side("code").and_then(|c| c.trim().parse().ok()).unwrap_or(0));
}
"#;

/// Compiled once per test run.
fn fake_bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("fake-claude-src");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("fake.rs"), FAKE).unwrap();
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
        let ok =
            std::process::Command::new(rustc).args(["-O", "-o", "fake", "fake.rs"]).current_dir(&dir).status().unwrap();
        assert!(ok.success());
        dir.join("fake")
    })
}

/// A fresh fake home: `<home>/.local/bin/claude` -> `<home>/.local/share/claude/versions/<v>`.
fn home(name: &str, out: &str) -> (PathBuf, PathBuf) {
    let h = fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap().join(format!("cc-{name}"));
    let _ = fs::remove_dir_all(&h);
    for d in [".local/bin", ".local/share/claude/versions"] {
        fs::create_dir_all(h.join(d)).unwrap();
    }
    let real = h.join(".local/share/claude/versions/2.1.302");
    fs::copy(fake_bin(), &real).unwrap();
    side(&real, "out", out);
    symlink(&real, h.join(".local/bin/claude")).unwrap();
    (h, real)
}

fn side(real: &Path, ext: &str, v: &str) {
    fs::write(format!("{}.{ext}", real.display()), v).unwrap();
}

fn chmod(p: &Path, mode: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn finds_the_native_install_resolves_the_link_and_reads_the_version() {
    let (h, real) = home("native", "2.1.302 (Claude Code)\n");
    let f = detect(None, &h, &[]).unwrap();
    assert_eq!((f.path, f.version), (real.clone(), Version(2, 1, 302)));
    // `--version` ran with nothing but HOME and a fixed PATH, from HOME, with one argument.
    let log = fs::read_to_string(format!("{}.log", real.display())).unwrap();
    let mut lines: Vec<&str> = log.lines().filter(|l| !l.starts_with("env __CF")).collect();
    lines.sort();
    let want = [
        "arg --version".to_owned(),
        format!("cwd {}", h.display()),
        format!("env HOME={}", h.display()),
        "env PATH=/usr/bin:/bin".to_owned(),
    ];
    assert_eq!(lines, want);
}

#[test]
fn order_is_custom_then_local_then_system_and_the_first_present_wins() {
    let (h, real) = home("order", "2.1.400\n");
    let (other, other_real) = home("order-other", "3.0.0\n");
    let sys = other.join(".local/bin/claude");
    let sys = sys.to_str().unwrap();
    // Custom path first, then ~/.local/bin, then the system list.
    assert_eq!(detect(Some(&other_real), &h, &[sys]).unwrap().version, Version(3, 0, 0));
    assert_eq!(detect(None, &h, &[sys]).unwrap().path, real);
    fs::remove_file(h.join(".local/bin/claude")).unwrap();
    assert_eq!(detect(None, &h, &[sys]).unwrap().path, other_real);
    // A dangling link counts as absent; nothing left is not found.
    symlink(h.join("gone"), h.join(".local/bin/claude")).unwrap();
    assert_eq!(detect(None, &h, &[sys]).unwrap().path, other_real);
    assert_eq!(detect(None, &h, &["/nonexistent/claude"]).unwrap_err(), E::NotFound);
    // A relative custom path is refused outright.
    assert_eq!(detect(Some(Path::new("bin/claude")), &h, &[sys]).unwrap_err(), E::Unsafe);
    // The first present one fails a check: stop, do not fall through to the next.
    chmod(&real, 0o777);
    fs::remove_file(h.join(".local/bin/claude")).unwrap();
    symlink(&real, h.join(".local/bin/claude")).unwrap();
    assert_eq!(detect(None, &h, &[sys]).unwrap_err(), E::Unsafe);
}

#[test]
fn check_refuses_writable_files_and_folders_scripts_and_other_formats() {
    let (h, real) = home("check", "2.1.302\n");
    check(&real, &h).unwrap();
    check(Path::new("/bin/ls"), &h).unwrap(); // owned by root, fat Mach-O
    assert_eq!(check(&h.join(".local/bin/claude"), &h).unwrap_err(), E::Unsafe, "not resolved");
    assert_eq!(check(&h.join(".local/share/claude/versions"), &h).unwrap_err(), E::Unsafe, "a folder");
    let fifo = h.join(".local/share/claude/fifo");
    assert!(std::process::Command::new("mkfifo").args(["-m", "755"]).arg(&fifo).status().unwrap().success());
    assert_eq!(check(&fifo, &h).unwrap_err(), E::Unsafe, "a FIFO is never opened");
    for mode in [0o775, 0o757] {
        chmod(&real, mode);
        assert_eq!(check(&real, &h).unwrap_err(), E::Unsafe, "{mode:o}");
    }
    chmod(&real, 0o755);
    let dir = real.parent().unwrap();
    for mode in [0o775, 0o777, 0o1777] {
        chmod(dir, mode);
        assert_eq!(check(&real, &h).unwrap_err(), E::Unsafe, "folder {mode:o}");
    }
    chmod(dir, 0o755);
    check(&real, &h).unwrap();
    // A script (npm install) points to the install guide; anything else is unsafe.
    let s = dir.join("script");
    for (body, want) in
        [(&b"#!/usr/bin/env node\n"[..], E::NotFound), (b"\x7fELF\x02\x01", E::Unsafe), (b"ab", E::Unsafe)]
    {
        fs::write(&s, body).unwrap();
        chmod(&s, 0o755);
        assert_eq!(check(&s, &h).unwrap_err(), want);
    }
    // Owned by someone else: with `/` as home the user is root, and the fake is not root's.
    assert_eq!(check(&real, Path::new("/")).unwrap_err(), E::Unsafe);
    assert_eq!(check(&real, Path::new("/nonexistent")).unwrap_err(), E::Unsafe);
}

#[test]
fn version_floor_and_shapes() {
    assert!(Version(2, 1, 301) < MIN_VERSION && MIN_VERSION < Version(2, 2, 0));
    for ok in ["2.1.302", "2.1.302 (Claude Code)", "10.0.0\n"] {
        assert!(Version::parse(ok).is_some(), "{ok}");
    }
    for bad in ["", "v2.1.302", "2.1", "2.1.302.1", "2.1.302-beta", "2..302", "2.1.x", "2.1.+302", "99999999999.0.0"] {
        assert_eq!(Version::parse(bad), None, "{bad}");
    }
    let (h, real) = home("ver", "");
    for (out, want) in [("2.1.301 (Claude Code)\n", E::VersionUnsupported), ("Claude Code\n", E::VersionUnsupported)] {
        side(&real, "out", out);
        assert_eq!(version(&real, &h).unwrap_err(), want, "{out}");
    }
    side(&real, "out", &"9".repeat(257));
    assert_eq!(version(&real, &h).unwrap_err(), E::Failed, "too long");
    side(&real, "out", &format!("2.1.302{}", " ".repeat(249)));
    assert_eq!(version(&real, &h).unwrap(), MIN_VERSION, "256 bytes is fine");
    side(&real, "code", "3");
    assert_eq!(version(&real, &h).unwrap_err(), E::Failed, "non-zero exit");
    assert_eq!(E::VersionUnsupported.code(), "claude_code_version_unsupported");
}

#[test]
fn a_hanging_version_is_killed_at_the_deadline() {
    let (h, real) = home("hang", "2.1.302\n");
    side(&real, "sleep", "");
    let t = std::time::Instant::now();
    assert_eq!(version(&real, &h).unwrap_err(), E::Failed);
    let took = t.elapsed();
    assert!(took >= std::time::Duration::from_secs(5) && took < std::time::Duration::from_secs(7), "{took:?}");
    let ps = std::process::Command::new("pgrep").args(["-f", real.to_str().unwrap()]).output().unwrap();
    assert!(ps.stdout.is_empty(), "the fake is still running");
}
