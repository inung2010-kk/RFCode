//! Unit tests for the installed-CLI parsers, strict package checks, codesign display parser and the
//! status-only coordinator. All files are synthetic; no real CLI, codesign, HOME or network is used.

use super::*;
use std::cell::RefCell;
use std::os::unix::process::ExitStatusExt;
use std::sync::atomic::{AtomicU64, Ordering};

/// The escaped-reader test intentionally keeps the shared gate unavailable until its synthetic
/// descendant exits. Serialize real `run_bounded` tests so that state cannot leak into another test.
static TEST_RUN_LOCK: Mutex<()> = Mutex::new(());

fn run_bounded_test(
    command: Command,
    budget: Duration,
    cap: usize,
    env: &[(OsString, OsString)],
) -> Result<CommandOutput, Error> {
    let _guard = TEST_RUN_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    run_bounded(command, Instant::now() + budget, cap, env)
}

fn host_cpu() -> u32 {
    if cfg!(target_arch = "aarch64") {
        0x0100_000c
    } else {
        0x0100_0007
    }
}

fn header(filetype: u32) -> [u8; 32] {
    let mut h = [0u8; 32];
    h[..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
    h[4..8].copy_from_slice(&host_cpu().to_le_bytes());
    h[8..12].copy_from_slice(&3u32.to_le_bytes());
    h[12..16].copy_from_slice(&filetype.to_le_bytes());
    h
}

fn write_code(path: &Path, filetype: u32) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, header(filetype)).unwrap();
    let mut m = fs::metadata(path).unwrap().permissions();
    m.set_mode(0o755);
    fs::set_permissions(path, m).unwrap();
}

fn write_data(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"data").unwrap();
    let mut m = fs::metadata(path).unwrap().permissions();
    m.set_mode(0o644);
    fs::set_permissions(path, m).unwrap();
}

fn metadata_text(exec: Option<&str>) -> String {
    let exec = match exec {
        Some(value) => format!(r#","execServer":"{value}""#),
        None => String::new(),
    };
    format!(
        r#"{{"layoutVersion":1,"version":"0.177.1","target":"{}","variant":"codex","entrypoint":"bin/codex"{exec},"resourcesDir":"codex-resources","pathDir":"codex-path"}}"#,
        host_target()
    )
}

fn package(root: &Path, install: InstallKind) {
    let exec = match install {
        InstallKind::Native => Some("bin/codex-exec-server"),
        InstallKind::NpmNative => None,
    };
    write_data(&root.join("codex-package.json"));
    fs::write(root.join("codex-package.json"), metadata_text(exec).as_bytes()).unwrap();
    for path in ["bin/codex", "bin/codex-code-mode-host", "codex-path/rg", "codex-resources/voice/bin/codex-voice-host"]
    {
        write_code(&root.join(path), 0x2);
    }
    if install == InstallKind::Native {
        write_code(&root.join("bin/codex-exec-server"), 0x2);
    }
    write_data(&root.join("codex-resources/voice/runtime.json"));
}

fn package_with_meta(root: &Path, meta: &str) {
    write_data(&root.join("codex-package.json"));
    fs::write(root.join("codex-package.json"), meta).unwrap();
    for path in ["bin/codex", "bin/codex-code-mode-host", "codex-path/rg"] {
        write_code(&root.join(path), 0x2);
    }
    write_code(&root.join("bin/codex-exec-server"), 0x2);
    write_data(&root.join("codex-resources/voice/runtime.json"));
}

fn voice(root: &Path, rel: &str, filetype: u32) {
    write_code(&root.join(rel), filetype);
}

struct Accept;
impl Signer for Accept {
    fn verify(&self, _: &Path, _: &str) -> Result<(), Error> {
        Ok(())
    }
}

struct Reject(&'static str);
impl Signer for Reject {
    fn verify(&self, _: &Path, id: &str) -> Result<(), Error> {
        if id == self.0 {
            Err(Error::Unsafe)
        } else {
            Ok(())
        }
    }
}

struct Swap {
    path: PathBuf,
    once: Cell<bool>,
}

impl Signer for Swap {
    fn verify(&self, _: &Path, _: &str) -> Result<(), Error> {
        if !self.once.replace(true) {
            let mut data = fs::read(&self.path).unwrap();
            data[20] ^= 0xff;
            fs::write(&self.path, data).unwrap();
        }
        Ok(())
    }
}

struct AddFile {
    dir: PathBuf,
    once: Cell<bool>,
}

impl Signer for AddFile {
    fn verify(&self, _: &Path, _: &str) -> Result<(), Error> {
        if !self.once.replace(true) {
            write_data(&self.dir.join("late.txt"));
        }
        Ok(())
    }
}

fn temp(name: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let p = std::env::temp_dir().join(format!(
        "rf-codex-cli-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn check(root: &Path, install: InstallKind, signer: &dyn Signer) -> Result<Package, Error> {
    check_package(root, install, &root.join("bin/codex"), signer)
}

#[test]
fn c2_adapt_fresh_comparison_uses_c1_shared_ancestor_identity() {
    let dir = temp("c2-ancestor-comparison");
    package(&dir, InstallKind::Native);
    let checked = check(&dir, InstallKind::Native, &Accept).unwrap();
    let mut later = checked.clone();
    let id = &mut later.snapshot.ancestors[0].1;
    id.mtime ^= 1;
    id.mtime_ns ^= 1;
    id.ctime ^= 1;
    id.ctime_ns ^= 1;
    id.nlink ^= 1;
    id.size ^= 1;
    assert!(checked.same_discovery(&later));
    for field in ["ino", "mode", "uid", "gid", "dev"] {
        let mut changed = later.clone();
        let id = &mut changed.snapshot.ancestors[0].1;
        match field {
            "ino" => id.ino ^= 1,
            "mode" => id.mode ^= 1,
            "uid" => id.uid ^= 1,
            "gid" => id.gid ^= 1,
            "dev" => id.dev ^= 1,
            _ => unreachable!(),
        }
        assert!(!checked.same_discovery(&changed), "{field}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn c2_adapt_fresh_comparison_keeps_all_package_and_provenance_fields() {
    let dir = temp("c2-exact-comparison");
    package(&dir, InstallKind::Native);
    let checked = check(&dir, InstallKind::Native, &Accept).unwrap();
    for field in ["root", "entry", "version", "install", "origin", "roots", "scan", "link", "chain", "package"] {
        let mut changed = checked.clone();
        match field {
            "root" => changed.root.push("other"),
            "entry" => changed.entry.push("other"),
            "version" => changed.version = Version(0, 177, 2),
            "install" => changed.install = InstallKind::NpmNative,
            "origin" => changed.snapshot.install = InstallKind::NpmNative,
            "roots" => changed.snapshot.ancestor_roots.push(dir.join("other")),
            "scan" => changed.snapshot.scan.metadata_id.ino ^= 1,
            "link" => changed.snapshot.entry_link.push("other"),
            "chain" => changed.snapshot.entry_chain.final_id.ino ^= 1,
            "package" => changed.snapshot.package_chain.final_id.ino ^= 1,
            _ => unreachable!(),
        }
        assert!(!checked.same_discovery(&changed), "{field}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn version_is_strict_and_minimum_is_enforced() {
    assert_eq!(Version::parse("codex-cli 0.177.1\n"), Some(Version(0, 177, 1)));
    assert_eq!(Version::parse("codex-cli 0.174.0"), Some(Version(0, 174, 0)));
    for bad in [
        "codex-cli 0.177.1\n\n",
        "codex-cli 0.177\n",
        "codex-cli 0.177.1.2\n",
        "codex-cli v0.177.1\n",
        "codex-cli 0.177.1\r\n",
        "codex-cli 00.177.1",
        "codex-cli 0.0177.1",
        "codex-cli 0.177.01",
        "codex-cli 0.173.9\r\n",
    ] {
        assert_eq!(Version::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn status_parser_classifies_only_the_documented_lines() {
    assert_eq!(parse_status(Some(0), "", "Logged in using ChatGPT\n"), Ok(Status::chatgpt()));
    assert_eq!(parse_status(Some(1), "", "Not logged in\n"), Ok(Status::signed_out()));
    assert_eq!(
        parse_status(Some(0), "", "Logged in using access token\n"),
        Ok(Status { signed_in: false, method: Some(AuthMethod::AccessToken) })
    );
    assert_eq!(
        parse_status(Some(0), "", "API key configured - sk-***\nAPI key authentication is enabled\n"),
        Ok(Status { signed_in: false, method: Some(AuthMethod::ApiKey) })
    );
    assert_eq!(
        parse_status(Some(0), "", "Logged in using workload identity\nWorkspace: synthetic\n"),
        Ok(Status { signed_in: false, method: Some(AuthMethod::WorkloadIdentity) })
    );
    assert_eq!(parse_status(Some(0), "warn\n", "Logged in using ChatGPT\n"), Err(Error::Unavailable));
    assert_eq!(parse_status(Some(0), "", " warning\nLogged in using ChatGPT\n"), Err(Error::Unavailable));
    assert_eq!(parse_status(Some(1), "", "Error checking login status: x\n"), Err(Error::Unavailable));
    assert_eq!(parse_status(Some(0), "", "Logged in using ChatGPT\r\n"), Err(Error::Unavailable));
    assert_eq!(parse_status(Some(0), "", "Logged in using ChatGPT\0\n"), Err(Error::Unavailable));
}

#[test]
fn metadata_duplicate_depth_size_and_links_are_unsafe() {
    let root = temp("meta-dup");
    let target = host_target();
    package_with_meta(
        &root,
        &format!(
            r#"{{"layoutVersion":1,"layoutVersion":1,"version":"0.177.1","target":"{target}","variant":"codex","entrypoint":"bin/codex","execServer":"bin/codex-exec-server","resourcesDir":"codex-resources","pathDir":"codex-path"}}"#
        ),
    );
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("meta-depth");
    let target = host_target();
    package_with_meta(
        &root,
        &format!(
            r#"{{"layoutVersion":1,"version":"0.177.1","target":"{target}","variant":"codex","entrypoint":"bin/codex","resourcesDir":"codex-resources","pathDir":"codex-path","x":{{"a":{{"b":{{"c":1}}}}}}}}"#
        ),
    );
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("meta-big");
    package(&root, InstallKind::Native);
    let mut text = metadata_text(Some("bin/codex-exec-server"));
    text.push_str(&" ".repeat((PACKAGE_JSON_MAX as usize + 1) - text.len()));
    fs::write(root.join("codex-package.json"), text).unwrap();
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("meta-link");
    package(&root, InstallKind::Native);
    let real = root.join("real.json");
    fs::write(&real, metadata_text(Some("bin/codex-exec-server"))).unwrap();
    fs::remove_file(root.join("codex-package.json")).unwrap();
    std::os::unix::fs::symlink(&real, root.join("codex-package.json")).unwrap();
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("meta-hard");
    package(&root, InstallKind::Native);
    fs::hard_link(root.join("codex-package.json"), root.join("meta-hard.json")).unwrap();
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn metadata_unknown_layout_and_fields_are_version_unsupported() {
    let root = temp("meta-layout");
    package(&root, InstallKind::Native);
    fs::write(
        root.join("codex-package.json"),
        metadata_text(Some("bin/codex-exec-server")).replace("\"layoutVersion\":1", "\"layoutVersion\":2"),
    )
    .unwrap();
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::VersionUnsupported));
    let _ = fs::remove_dir_all(&root);

    let root = temp("meta-unknown");
    package(&root, InstallKind::Native);
    fs::write(
        root.join("codex-package.json"),
        metadata_text(Some("bin/codex-exec-server")).replace("}", ",\"unknown\":1}"),
    )
    .unwrap();
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::VersionUnsupported));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn exec_server_follows_the_install_kind() {
    let root = temp("exec-native");
    package(&root, InstallKind::Native);
    assert!(check(&root, InstallKind::Native, &Accept).is_ok());
    let _ = fs::remove_dir_all(&root);

    let root = temp("exec-native-none");
    package(&root, InstallKind::Native);
    fs::remove_file(root.join("bin/codex-exec-server")).unwrap();
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("exec-native-field");
    package(&root, InstallKind::Native);
    fs::write(root.join("codex-package.json"), metadata_text(None)).unwrap();
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("exec-npm-none");
    package(&root, InstallKind::NpmNative);
    assert!(check(&root, InstallKind::NpmNative, &Accept).is_ok());
    let _ = fs::remove_dir_all(&root);

    let root = temp("exec-npm-both");
    package(&root, InstallKind::NpmNative);
    write_code(&root.join("bin/codex-exec-server"), 0x2);
    fs::write(root.join("codex-package.json"), metadata_text(Some("bin/codex-exec-server"))).unwrap();
    assert!(check(&root, InstallKind::NpmNative, &Accept).is_ok());
    let _ = fs::remove_dir_all(&root);

    let root = temp("exec-npm-field");
    package(&root, InstallKind::NpmNative);
    fs::write(root.join("codex-package.json"), metadata_text(Some("bin/codex-exec-server"))).unwrap();
    assert_eq!(check(&root, InstallKind::NpmNative, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("exec-npm-file");
    package(&root, InstallKind::NpmNative);
    write_code(&root.join("bin/codex-exec-server"), 0x2);
    assert_eq!(check(&root, InstallKind::NpmNative, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("exec-null");
    package(&root, InstallKind::NpmNative);
    fs::write(
        root.join("codex-package.json"),
        metadata_text(None).replace("\"resourcesDir\"", "\"execServer\":null,\"resourcesDir\""),
    )
    .unwrap();
    assert_eq!(check(&root, InstallKind::NpmNative, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn voice_rule_accepts_two_fixed_directories_and_rejects_nested_and_leading_dot() {
    let root = temp("voice-ok");
    package(&root, InstallKind::Native);
    voice(&root, "codex-resources/voice/lib/libgstapp-1.0.0.dylib", 0x6);
    voice(&root, "codex-resources/voice/plugins/libgstapp.dylib", 0x6);
    assert!(check(&root, InstallKind::Native, &Accept).is_ok());
    let _ = fs::remove_dir_all(&root);

    let root = temp("voice-nested");
    package(&root, InstallKind::Native);
    voice(&root, "codex-resources/voice/lib/sub/libx.dylib", 0x6);
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("voice-dot");
    package(&root, InstallKind::Native);
    voice(&root, "codex-resources/voice/lib/.libx.dylib", 0x6);
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("voice-long");
    package(&root, InstallKind::Native);
    let long = format!("codex-resources/voice/lib/{}.dylib", "a".repeat(130));
    voice(&root, &long, 0x6);
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn signer_rejection_is_fatal() {
    let root = temp("voice-signer");
    package(&root, InstallKind::Native);
    voice(&root, "codex-resources/voice/lib/libgstapp.dylib", 0x6);
    assert_eq!(
        check(&root, InstallKind::Native, &Reject("com.openai.codex.voice.libgstapp.dylib")),
        Err(Error::Unsafe)
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn voice_rule_rejects_bad_filetype_duplicate_and_count() {
    let root = temp("voice-type");
    package(&root, InstallKind::Native);
    voice(&root, "codex-resources/voice/lib/libgstapp.dylib", 0x8);
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("voice-dup");
    package(&root, InstallKind::Native);
    voice(&root, "codex-resources/voice/lib/libgstapp.dylib", 0x6);
    voice(&root, "codex-resources/voice/plugins/libgstapp.dylib", 0x6);
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("voice-25");
    package(&root, InstallKind::Native);
    for i in 0..25 {
        voice(&root, &format!("codex-resources/voice/lib/libx{i}.dylib"), 0x6);
    }
    assert!(check(&root, InstallKind::Native, &Accept).is_ok());
    let _ = fs::remove_dir_all(&root);

    let root = temp("voice-65");
    package(&root, InstallKind::Native);
    for i in 0..=MAX_VOICE_DYLIBS {
        voice(&root, &format!("codex-resources/voice/lib/libx{i}.dylib"), 0x6);
    }
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn writable_directories_and_links_are_refused() {
    let root = temp("bin-writable");
    package(&root, InstallKind::Native);
    let mut mode = fs::metadata(root.join("bin")).unwrap().permissions();
    mode.set_mode(0o777);
    fs::set_permissions(root.join("bin"), mode).unwrap();
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("bin-link");
    package(&root, InstallKind::Native);
    let real = root.join("real-bin");
    fs::rename(root.join("bin"), &real).unwrap();
    std::os::unix::fs::symlink(&real, root.join("bin")).unwrap();
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("file-link");
    package(&root, InstallKind::Native);
    let target = root.join("codex-path/rg");
    let real = root.join("codex-path/real-rg");
    fs::rename(&target, &real).unwrap();
    std::os::unix::fs::symlink(&real, &target).unwrap();
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn swap_during_verify_and_listing_change_are_refused() {
    let root = temp("swap");
    package(&root, InstallKind::Native);
    let path = root.join("bin/codex");
    assert_eq!(check(&root, InstallKind::Native, &Swap { path, once: Cell::new(false) }), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("listing");
    package(&root, InstallKind::Native);
    let dir = root.join("bin");
    assert_eq!(check(&root, InstallKind::Native, &AddFile { dir, once: Cell::new(false) }), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn revalidation_detects_late_file_and_entry_changes() {
    let root = temp("reval");
    package(&root, InstallKind::Native);
    let pkg = check(&root, InstallKind::Native, &Accept).unwrap();
    pkg.revalidate(&Accept).unwrap();
    write_data(&root.join("bin/late.txt"));
    assert_eq!(pkg.revalidate(&Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("reval-entry");
    package(&root, InstallKind::Native);
    let pkg = check(&root, InstallKind::Native, &Accept).unwrap();
    fs::write(root.join("bin/codex"), header(0x2)).unwrap();
    assert_eq!(pkg.revalidate(&Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn directory_mode_policy_is_narrow() {
    let euid_path = Path::new("/opt/homebrew/Caskroom/codex/0.177.1");
    assert!(dir_mode_ok(euid_path, 0o775, 80));
    assert!(!dir_mode_ok(euid_path, 0o775, 20));
    assert!(!dir_mode_ok(euid_path, 0o777, 80));
    assert!(!dir_mode_ok(Path::new("/opt/homebrew2/x"), 0o775, 80));
    assert!(!dir_mode_ok(Path::new("/opt/x"), 0o775, 80));
    assert!(dir_mode_ok(Path::new("/usr/local/lib/node_modules/x"), 0o775, 80));
    assert!(dir_mode_ok(Path::new("/private/var/folders/x"), 0o755, 20));
}

fn homebrew_layout(base: &Path) -> (PathBuf, PathBuf) {
    let prefix = base.join("homebrew");
    let pkg = prefix.join("Caskroom/codex/0.177.1");
    fs::create_dir_all(&pkg).unwrap();
    package(&pkg, InstallKind::Native);
    fs::create_dir_all(prefix.join("bin")).unwrap();
    std::os::unix::fs::symlink(pkg.join("bin/codex"), prefix.join("bin/codex")).unwrap();
    (prefix, pkg)
}

#[test]
fn fixed_discovery_uses_homebrew_then_stops_on_a_broken_entry() {
    let base = temp("detect");
    let (prefix, _pkg) = homebrew_layout(&base);
    let found = detect(std::slice::from_ref(&prefix), &Accept).unwrap();
    assert_eq!(found.version, Version(0, 177, 1));
    assert_eq!(found.install, InstallKind::Native);

    let broken = base.join("broken");
    fs::create_dir_all(broken.join("bin")).unwrap();
    std::os::unix::fs::symlink(base.join("missing"), broken.join("bin/codex")).unwrap();
    assert_eq!(detect(&[broken, prefix], &Accept), Err(Error::NotFound));
    let _ = fs::remove_dir_all(&base);
}

fn npm_layout(base: &Path, sibling: bool) -> (PathBuf, PathBuf) {
    let prefix = base.join("prefix");
    let wrapper = prefix.join("lib/node_modules/@openai/codex");
    fs::create_dir_all(wrapper.join("bin")).unwrap();
    write_data(&wrapper.join("bin/codex.js"));
    write_data(&wrapper.join("package.json"));
    let platform = if cfg!(target_arch = "aarch64") { "codex-darwin-arm64" } else { "codex-darwin-x64" };
    let target = host_target();
    let native = if sibling {
        prefix.join("lib/node_modules/@openai").join(platform).join("vendor").join(target)
    } else {
        wrapper.join("node_modules/@openai").join(platform).join("vendor").join(target)
    };
    fs::create_dir_all(&native).unwrap();
    package(&native, InstallKind::NpmNative);
    fs::create_dir_all(prefix.join("bin")).unwrap();
    std::os::unix::fs::symlink("../lib/node_modules/@openai/codex/bin/codex.js", prefix.join("bin/codex")).unwrap();
    (prefix, native)
}

#[test]
fn npm_wrapper_accepts_the_fixed_nested_and_sibling_native_paths() {
    let base = temp("npm-nested");
    let (prefix, native) = npm_layout(&base, false);
    let found = detect(std::slice::from_ref(&prefix), &Accept).unwrap();
    assert_eq!(found.root, fs::canonicalize(native).unwrap());
    assert_eq!(found.install, InstallKind::NpmNative);
    let _ = fs::remove_dir_all(&base);

    let base = temp("npm-sibling");
    let (prefix, native) = npm_layout(&base, true);
    let found = detect(std::slice::from_ref(&prefix), &Accept).unwrap();
    assert_eq!(found.root, fs::canonicalize(native).unwrap());
    assert_eq!(found.install, InstallKind::NpmNative);
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn npm_wrapper_rejects_other_js_and_untrusted_native_candidates() {
    let base = temp("npm-other");
    let prefix = base.join("prefix");
    fs::create_dir_all(prefix.join("bin")).unwrap();
    write_data(&prefix.join("bin/codex.js"));
    std::os::unix::fs::symlink("codex.js", prefix.join("bin/codex")).unwrap();
    assert_eq!(detect(std::slice::from_ref(&prefix), &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&base);

    let base = temp("npm-missing");
    let prefix = base.join("prefix");
    fs::create_dir_all(prefix.join("bin")).unwrap();
    fs::create_dir_all(prefix.join("lib/node_modules/@openai/codex/bin")).unwrap();
    write_data(&prefix.join("lib/node_modules/@openai/codex/bin/codex.js"));
    std::os::unix::fs::symlink("../lib/node_modules/@openai/codex/bin/codex.js", prefix.join("bin/codex")).unwrap();
    assert_eq!(detect(std::slice::from_ref(&prefix), &Accept), Err(Error::NotFound));
    let _ = fs::remove_dir_all(&base);

    let base = temp("npm-broken-first");
    let (prefix, native) = npm_layout(&base, true);
    let platform = if cfg!(target_arch = "aarch64") { "codex-darwin-arm64" } else { "codex-darwin-x64" };
    let first = prefix
        .join("lib/node_modules/@openai/codex/node_modules/@openai")
        .join(platform)
        .join("vendor")
        .join(host_target());
    fs::create_dir_all(first.join("bin")).unwrap();
    std::os::unix::fs::symlink(prefix.join("missing"), first.join("bin/codex")).unwrap();
    assert_eq!(detect(std::slice::from_ref(&prefix), &Accept), Err(Error::Unsafe));
    assert!(native.exists());
    let _ = fs::remove_dir_all(&base);
}

struct FakeCodesign {
    calls: RefCell<Vec<Vec<String>>>,
    verify_ok: bool,
    display: Vec<u8>,
    bytes: usize,
}

impl FakeCodesign {
    fn new(verify_ok: bool, display: &str) -> Self {
        Self { calls: RefCell::new(Vec::new()), verify_ok, display: display.as_bytes().to_vec(), bytes: 0 }
    }
}

impl CodesignRunner for FakeCodesign {
    fn run(&self, args: &[&str], _deadline: Instant) -> Result<CommandOutput, Error> {
        self.calls.borrow_mut().push(args.iter().map(|arg| (*arg).to_owned()).collect());
        let (code, stdout, stderr) = if args.first() == Some(&"--verify") {
            (if self.verify_ok { 0 } else { 1 }, Vec::new(), Vec::new())
        } else {
            (0, Vec::new(), self.display.clone())
        };
        Ok(CommandOutput { status: std::process::ExitStatus::from_raw(code << 8), stdout, stderr, bytes: self.bytes })
    }
}

fn display(flags: &str, identifier: &str, team: &str) -> String {
    format!("Identifier={identifier}\nTeamIdentifier={team}\nCodeDirectory v=20500 size=1 flags=0x{flags}(runtime) hashes=1\n")
}

#[test]
fn codesign_parser_is_strict_and_records_fixed_argv() {
    let root = temp("signer");
    package(&root, InstallKind::Native);
    let fake = std::rc::Rc::new(FakeCodesign::new(true, &display("10000", "codex", TEAM)));
    let signer = SystemSigner::with_runner(Box::new(fake.clone()));
    signer.begin(Instant::now() + PACKAGE_TIMEOUT);
    signer.verify(&root.join("bin/codex"), "codex").unwrap();
    let calls = fake.calls.borrow();
    let want: [String; 3] = ["--verify".into(), "--strict".into(), "--all-architectures".into()];
    assert!(calls[0].starts_with(&want));
    assert!(calls[1].contains(&"--display".into()));
    assert!(calls[1].contains(&"arm64".into()) || calls[1].contains(&"x86_64".into()));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn codesign_parser_rejects_runtime_missing_duplicates_and_bad_utf8() {
    let root = temp("signer-bad");
    package(&root, InstallKind::Native);
    for display in [
        display("1000000", "codex", TEAM),
        display("10000", "other", TEAM),
        display("10000", "codex", "OTHERTEAM"),
        format!("Identifier=codex\nIdentifier=codex\nTeamIdentifier={TEAM}\nCodeDirectory v=1 flags=0x10000\n"),
        String::new(),
    ] {
        let fake = std::rc::Rc::new(FakeCodesign::new(true, &display));
        let signer = SystemSigner::with_runner(Box::new(fake));
        signer.begin(Instant::now() + PACKAGE_TIMEOUT);
        assert_eq!(signer.verify(&root.join("bin/codex"), "codex"), Err(Error::Unsafe), "{display:?}");
    }
    let fake = std::rc::Rc::new(FakeCodesign {
        calls: RefCell::new(Vec::new()),
        verify_ok: true,
        display: vec![0xff],
        bytes: 0,
    });
    let signer = SystemSigner::with_runner(Box::new(fake));
    signer.begin(Instant::now() + PACKAGE_TIMEOUT);
    assert_eq!(signer.verify(&root.join("bin/codex"), "codex"), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn codesign_verify_failure_is_unsafe_even_when_display_passes() {
    let root = temp("signer-verify");
    package(&root, InstallKind::Native);
    let fake = std::rc::Rc::new(FakeCodesign::new(false, &display("10000", "codex", TEAM)));
    let signer = SystemSigner::with_runner(Box::new(fake));
    signer.begin(Instant::now() + PACKAGE_TIMEOUT);
    assert_eq!(signer.verify(&root.join("bin/codex"), "codex"), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

struct FakeTransport {
    steps: RefCell<Vec<Step>>,
    argv: RefCell<Vec<Vec<String>>>,
    version: Vec<u8>,
    version_exit: i32,
    status: Vec<u8>,
    status_exit: i32,
}

impl FakeTransport {
    fn new(version: &str, version_exit: i32, status: &str, status_exit: i32) -> Self {
        Self {
            steps: RefCell::new(Vec::new()),
            argv: RefCell::new(Vec::new()),
            version: version.as_bytes().to_vec(),
            version_exit,
            status: status.as_bytes().to_vec(),
            status_exit,
        }
    }
}

impl CliTransport for FakeTransport {
    fn run(&self, step: Step, _deadline: Instant) -> Result<RunOutput, Error> {
        self.steps.borrow_mut().push(step);
        let argv: Vec<String> = step.argv().iter().map(|arg| (*arg).to_owned()).collect();
        self.argv.borrow_mut().push(argv.clone());
        match step {
            Step::Version => {
                Ok(RunOutput { argv, exit: Some(self.version_exit), stdout: self.version.clone(), stderr: Vec::new() })
            }
            Step::Status => {
                Ok(RunOutput { argv, exit: Some(self.status_exit), stdout: Vec::new(), stderr: self.status.clone() })
            }
        }
    }
}

#[test]
fn coordinator_runs_version_then_status_and_never_login() {
    let transport = FakeTransport::new("codex-cli 0.177.1\n", 0, "Logged in using ChatGPT\n", 0);
    let status = run_status_check(&transport, Version(0, 177, 1), STATUS_TOTAL_TIMEOUT).unwrap();
    assert_eq!(status, Status::chatgpt());
    assert_eq!(*transport.steps.borrow(), vec![Step::Version, Step::Status]);
    assert!(transport.argv.borrow().iter().all(|argv| argv.as_slice() != ["login"]));
    assert_eq!(transport.argv.borrow()[0], vec!["--version"]);
    assert_eq!(transport.argv.borrow()[1], vec!["login", "status"]);

    let transport = FakeTransport::new("codex-cli 0.177.1\n", 0, "Not logged in\n", 1);
    assert_eq!(run_status_check(&transport, Version(0, 177, 1), STATUS_TOTAL_TIMEOUT), Ok(Status::signed_out()));
    assert_eq!(*transport.steps.borrow(), vec![Step::Version, Step::Status]);
}

#[test]
fn coordinator_requires_the_exact_package_version_and_stops_before_status() {
    let transport = FakeTransport::new("codex-cli 0.177.2\n", 0, "Logged in using ChatGPT\n", 0);
    assert_eq!(run_status_check(&transport, Version(0, 177, 1), STATUS_TOTAL_TIMEOUT), Err(Error::VersionUnsupported));
    assert_eq!(*transport.steps.borrow(), vec![Step::Version]);

    let transport = FakeTransport::new("codex-cli 0.177.1\n", 1, "Logged in using ChatGPT\n", 0);
    assert_eq!(run_status_check(&transport, Version(0, 177, 1), STATUS_TOTAL_TIMEOUT), Err(Error::Unavailable));
    assert_eq!(*transport.steps.borrow(), vec![Step::Version]);
}

#[test]
fn status_env_passes_home_and_codex_home_but_version_does_not() {
    let home: OsString = "/synthetic/home".into();
    let codex: OsString = "/synthetic/codex-home".into();
    let status = step_env(Step::Status, Some(home.clone()), Some(codex.clone()));
    assert!(status.contains(&("HOME".into(), home.clone())));
    assert!(status.contains(&("CODEX_HOME".into(), codex.clone())));
    let version = step_env(Step::Version, Some(home), Some(codex));
    assert_eq!(version, vec![("HOME".into(), "/synthetic/home".into())]);
}

#[test]
fn child_receives_status_env_and_missing_codex_home_is_absent() {
    let env = step_env(Step::Status, Some("/synthetic/home".into()), Some("rf-canary-codex-home-123".into()));
    let out = run_bounded_test(Command::new("/usr/bin/env"), Duration::from_secs(2), 8192, &env).unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.lines().any(|line| line == "HOME=/synthetic/home"), "{text}");
    assert!(text.lines().any(|line| line == "CODEX_HOME=rf-canary-codex-home-123"), "{text}");

    let env = step_env(Step::Status, Some("/synthetic/home".into()), None);
    let out = run_bounded_test(Command::new("/usr/bin/env"), Duration::from_secs(2), 8192, &env).unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!text.lines().any(|line| line.starts_with("CODEX_HOME=")), "{text}");
}

#[test]
fn codex_home_value_does_not_reach_the_status_recorder() {
    let canary = "rf-canary-codex-home-do-not-record";
    let env = step_env(Step::Status, Some("/synthetic/home".into()), Some(canary.into()));
    assert!(env.iter().any(|(key, value)| key == "CODEX_HOME" && value == canary));
    let transport = FakeTransport::new("codex-cli 0.177.1\n", 0, "Logged in using ChatGPT\n", 0);
    let status = run_status_check(&transport, Version(0, 177, 1), STATUS_TOTAL_TIMEOUT).unwrap();
    assert_eq!(status, Status::chatgpt());
    let recorded = format!("{:?} {:?}", transport.argv.borrow(), transport.steps.borrow());
    assert!(!recorded.contains(canary), "{recorded}");
}

struct SwapMeta {
    path: PathBuf,
    once: Cell<bool>,
}

impl Signer for SwapMeta {
    fn verify(&self, _: &Path, _: &str) -> Result<(), Error> {
        if !self.once.replace(true) {
            let mut text = fs::read_to_string(&self.path).unwrap();
            text.push(' ');
            fs::write(&self.path, text).unwrap();
        }
        Ok(())
    }
}

fn write_fat_code(path: &Path) {
    let mut data = vec![0u8; 0x300];
    data[..4].copy_from_slice(&[0xca, 0xfe, 0xba, 0xbe]);
    data[4..8].copy_from_slice(&2u32.to_be_bytes());
    for (i, (cpu, offset)) in [(0x0100_000cu32, 0x100u32), (0x0100_0007, 0x200)].into_iter().enumerate() {
        let at = 8 + i * 20;
        data[at..at + 4].copy_from_slice(&cpu.to_be_bytes());
        data[at + 4..at + 8].copy_from_slice(&3u32.to_be_bytes());
        data[at + 8..at + 12].copy_from_slice(&offset.to_be_bytes());
        data[at + 12..at + 16].copy_from_slice(&32u32.to_be_bytes());
    }
    for (cpu, offset) in [(0x0100_000cu32, 0x100usize), (0x0100_0007, 0x200)] {
        data[offset..offset + 4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
        data[offset + 4..offset + 8].copy_from_slice(&cpu.to_le_bytes());
        data[offset + 8..offset + 12].copy_from_slice(&3u32.to_le_bytes());
        data[offset + 12..offset + 16].copy_from_slice(&0x2u32.to_le_bytes());
    }
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
    let mut mode = fs::metadata(path).unwrap().permissions();
    mode.set_mode(0o755);
    fs::set_permissions(path, mode).unwrap();
}

#[test]
fn metadata_directory_and_mode_swaps_are_refused() {
    let root = temp("swap-meta");
    package(&root, InstallKind::Native);
    let path = root.join("codex-package.json");
    assert_eq!(check(&root, InstallKind::Native, &SwapMeta { path, once: Cell::new(false) }), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("swap-dir");
    package(&root, InstallKind::Native);
    let pkg = check(&root, InstallKind::Native, &Accept).unwrap();
    fs::rename(root.join("bin"), root.join("bin-old")).unwrap();
    fs::create_dir(root.join("bin")).unwrap();
    write_code(&root.join("bin/codex"), 0x2);
    assert_eq!(pkg.revalidate(&Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("mode-change");
    package(&root, InstallKind::Native);
    let pkg = check(&root, InstallKind::Native, &Accept).unwrap();
    let mut mode = fs::metadata(root.join("codex-path")).unwrap().permissions();
    mode.set_mode(0o777);
    fs::set_permissions(root.join("codex-path"), mode).unwrap();
    assert_eq!(pkg.revalidate(&Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn homebrew_entry_link_swap_is_refused() {
    let base = temp("entry-swap");
    let (prefix, _pkg) = homebrew_layout(&base);
    let pkg = detect(std::slice::from_ref(&prefix), &Accept).unwrap();
    let second = base.join("homebrew/Caskroom/codex/0.177.2");
    fs::create_dir_all(&second).unwrap();
    package(&second, InstallKind::Native);
    fs::remove_file(prefix.join("bin/codex")).unwrap();
    std::os::unix::fs::symlink(second.join("bin/codex"), prefix.join("bin/codex")).unwrap();
    assert_eq!(pkg.revalidate(&Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn first_unsafe_prefix_stops_before_a_valid_second_prefix() {
    let base = temp("prefix-stop");
    let first = base.join("first");
    fs::create_dir_all(first.join("bin")).unwrap();
    write_data(&first.join("bin/codex"));
    let (second, _) = homebrew_layout(&base);
    assert_eq!(detect(&[first, second], &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn exec_server_typo_and_directory_are_unsafe() {
    let root = temp("exec-typo");
    package(&root, InstallKind::NpmNative);
    fs::write(root.join("codex-package.json"), metadata_text(Some("bin/other"))).unwrap();
    assert_eq!(check(&root, InstallKind::NpmNative, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("exec-dir");
    package(&root, InstallKind::Native);
    fs::remove_file(root.join("bin/codex-exec-server")).unwrap();
    fs::create_dir(root.join("bin/codex-exec-server")).unwrap();
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn codesign_package_budget_is_bounded() {
    let root = temp("signer-budget");
    package(&root, InstallKind::Native);
    let fake = std::rc::Rc::new(FakeCodesign {
        calls: RefCell::new(Vec::new()),
        verify_ok: true,
        display: display("10000", "codex", TEAM).into_bytes(),
        bytes: 150 * 1024,
    });
    let signer = SystemSigner::with_runner(Box::new(fake));
    signer.begin(Instant::now() + PACKAGE_TIMEOUT);
    assert_eq!(signer.verify(&root.join("bin/codex"), "codex"), Err(Error::Unavailable));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn fat_binary_displays_every_architecture() {
    let root = temp("fat");
    package(&root, InstallKind::Native);
    fs::remove_file(root.join("bin/codex")).unwrap();
    write_fat_code(&root.join("bin/codex"));
    assert!(check(&root, InstallKind::Native, &Accept).is_ok());
    let fake = std::rc::Rc::new(FakeCodesign::new(true, &display("10000", "codex", TEAM)));
    let signer = SystemSigner::with_runner(Box::new(fake.clone()));
    signer.begin(Instant::now() + PACKAGE_TIMEOUT);
    signer.verify(&root.join("bin/codex"), "codex").unwrap();
    let calls = fake.calls.borrow();
    let displays: Vec<_> = calls.iter().filter(|args| args.first().is_some_and(|arg| arg == "--display")).collect();
    assert_eq!(displays.len(), 2);
    assert!(displays.iter().any(|args| args.contains(&"arm64".into())));
    assert!(displays.iter().any(|args| args.contains(&"x86_64".into())));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn bounded_runner_cleans_the_group_and_caps_output() {
    let dir = temp("bounded-child");
    let pidfile = dir.join("pid");
    let mut command = Command::new("/bin/sh");
    command.args(["-c", &format!("sleep 5 & echo $! > '{}'; exit 0", pidfile.display())]);
    let out = run_bounded_test(command, Duration::from_secs(2), 1024, &[]);
    assert!(out.is_ok(), "{out:?}");
    let pid = fs::read_to_string(&pidfile).unwrap().trim().to_owned();
    let mut dead = false;
    for _ in 0..50 {
        let alive = Command::new("/bin/kill")
            .args(["-0", "--", &pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !alive {
            dead = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(dead, "same-group descendant survived the call");
    let _ = fs::remove_dir_all(&dir);

    let command = Command::new("/usr/bin/yes");
    assert!(run_bounded_test(command, Duration::from_millis(150), 1024, &[]).is_err());
}

#[test]
fn gate_wait_respects_deadline_and_never_spawns() {
    let _guard = TEST_RUN_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = temp("gate-deadline");
    let marker = dir.join("marker");
    let (tx, rx) = mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _gate = COMMAND_GATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        tx.send(()).expect("holder ready");
        std::thread::sleep(Duration::from_millis(700));
    });
    rx.recv_timeout(Duration::from_secs(1)).expect("holder took the gate");

    let start = Instant::now();
    let mut command = Command::new("/usr/bin/touch");
    command.arg(&marker);
    let out = run_bounded(command, start + Duration::from_millis(100), 1024, &[]);
    let elapsed = start.elapsed();
    assert_eq!(out.err(), Some(Error::Unavailable));
    assert!(!marker.exists(), "an expired waiter must not spawn a command");
    assert!(elapsed < Duration::from_millis(400), "lock wait was not bounded: {elapsed:?}");

    holder.join().expect("holder joined");
    assert!(run_bounded(Command::new("/usr/bin/env"), Instant::now() + Duration::from_secs(2), 1024, &[]).is_ok());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn spawn_bounded_refuses_an_expired_deadline_before_spawn() {
    let dir = temp("spawn-deadline");
    let marker = dir.join("marker");
    let mut command = Command::new("/usr/bin/touch");
    command.arg(&marker);
    assert_eq!(spawn_bounded(command, Instant::now() - Duration::from_millis(1)).err(), Some(Error::Unavailable));
    assert!(!marker.exists(), "expired spawn must not run the command");
    let _ = fs::remove_dir_all(&dir);
}

fn process_alive(pid: &str) -> bool {
    Command::new("/bin/kill")
        .args(["-0", "--", pid])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[test]
fn escaped_group_reader_is_refused_until_reaped() {
    let _guard = TEST_RUN_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(detached_reader_count(), 0);
    let dir = temp("escaped-reader");
    let pidfile = dir.join("pid");
    let marker = dir.join("marker");
    // The child calls setsid and inherits both command pipes. The parent only exits after the
    // child acknowledges, so the escaped descendant is guaranteed to be outside our group.
    let script = r#"
import os, sys, time
r, w = os.pipe()
pid = os.fork()
if pid == 0:
    os.close(r)
    os.setsid()
    with open(sys.argv[1], "w") as f:
        f.write(str(os.getpid()))
    os.write(w, b"x")
    time.sleep(2.5)
    os._exit(0)
os.close(w)
os.read(r, 1)
os.close(r)
os._exit(0)
"#;
    let mut command = Command::new("/usr/bin/python3");
    command.args(["-c", script, pidfile.to_str().unwrap()]);
    let first = run_bounded(command, Instant::now() + Duration::from_secs(3), 4096, &[]);
    assert_eq!(first.err(), Some(Error::Unavailable), "escaped pipe must fail the call");
    let detached = detached_reader_count();
    assert!((1..=2).contains(&detached), "detached readers: {detached}");

    let pid = fs::read_to_string(&pidfile).expect("descendant pidfile");
    let pid = pid.trim();
    let mut command = Command::new("/bin/sh");
    command.args(["-c", &format!("touch '{}'", marker.display())]);
    assert_eq!(
        run_bounded(command, Instant::now() + Duration::from_millis(500), 1024, &[]).err(),
        Some(Error::Unavailable)
    );
    assert!(!marker.exists(), "new work ran while an old reader was unreaped");
    for _ in 0..3 {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &format!("touch '{}'", marker.display())]);
        assert_eq!(
            run_bounded(command, Instant::now() + Duration::from_millis(500), 1024, &[]).err(),
            Some(Error::Unavailable)
        );
    }
    assert!(!marker.exists());
    assert_eq!(detached_reader_count(), detached, "refused calls must not add readers");

    let mut dead = false;
    for _ in 0..300 {
        if !process_alive(pid) {
            dead = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(dead, "synthetic descendant did not exit");

    let mut recovered = false;
    for _ in 0..100 {
        if run_bounded(Command::new("/usr/bin/env"), Instant::now() + Duration::from_secs(2), 1024, &[]).is_ok() {
            recovered = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(recovered, "gate did not recover after the reader was reaped");
    assert_eq!(detached_reader_count(), 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn escaped_group_reader_on_timeout_is_refused_until_reaped() {
    let _guard = TEST_RUN_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    assert_eq!(detached_reader_count(), 0);
    let dir = temp("escaped-reader-timeout");
    let pidfile = dir.join("pid");
    let script = r#"
import os, sys, time
r, w = os.pipe()
pid = os.fork()
if pid == 0:
    os.close(r)
    os.setsid()
    with open(sys.argv[1], "w") as f:
        f.write(str(os.getpid()))
    os.write(w, b"x")
    time.sleep(3)
    os._exit(0)
os.close(w)
os.read(r, 1)
os.close(r)
time.sleep(8)
os._exit(0)
"#;
    let mut command = Command::new("/usr/bin/python3");
    command.args(["-c", script, pidfile.to_str().unwrap()]);
    let first = run_bounded(command, Instant::now() + Duration::from_millis(1500), 4096, &[]);
    assert_eq!(first.err(), Some(Error::Unavailable), "deadline must stop the group");
    let detached = detached_reader_count();
    assert!((1..=2).contains(&detached), "detached readers: {detached}");

    let pid = fs::read_to_string(&pidfile).expect("descendant pidfile");
    let pid = pid.trim();
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "exit 0"]);
    assert_eq!(
        run_bounded(command, Instant::now() + Duration::from_millis(500), 1024, &[]).err(),
        Some(Error::Unavailable)
    );

    let mut dead = false;
    for _ in 0..300 {
        if !process_alive(pid) {
            dead = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(dead, "synthetic descendant did not exit");
    let mut recovered = false;
    for _ in 0..100 {
        if run_bounded(Command::new("/usr/bin/env"), Instant::now() + Duration::from_secs(2), 1024, &[]).is_ok() {
            recovered = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(recovered, "gate did not recover after the timeout reader was reaped");
    assert_eq!(detached_reader_count(), 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn npm_exec_leaf_must_be_absent_or_a_verified_regular_file() {
    let root = temp("exec-leaf-dir");
    package(&root, InstallKind::NpmNative);
    fs::create_dir(root.join("bin/codex-exec-server")).unwrap();
    assert_eq!(check(&root, InstallKind::NpmNative, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("exec-leaf-nonempty");
    package(&root, InstallKind::NpmNative);
    fs::create_dir(root.join("bin/codex-exec-server")).unwrap();
    write_data(&root.join("bin/codex-exec-server/note.txt"));
    assert_eq!(check(&root, InstallKind::NpmNative, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("exec-leaf-link");
    package(&root, InstallKind::NpmNative);
    std::os::unix::fs::symlink(root.join("bin/codex"), root.join("bin/codex-exec-server")).unwrap();
    assert_eq!(check(&root, InstallKind::NpmNative, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("exec-leaf-native-dir");
    package(&root, InstallKind::Native);
    fs::remove_file(root.join("bin/codex-exec-server")).unwrap();
    fs::create_dir(root.join("bin/codex-exec-server")).unwrap();
    assert_eq!(check(&root, InstallKind::Native, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

fn hop_layout(base: &Path) -> PathBuf {
    let prefix = base.join("prefix");
    let pkg = prefix.join("pkg");
    fs::create_dir_all(&pkg).unwrap();
    package(&pkg, InstallKind::Native);
    fs::create_dir_all(prefix.join("bin")).unwrap();
    fs::create_dir_all(prefix.join("hop")).unwrap();
    std::os::unix::fs::symlink("../hop/next", prefix.join("bin/codex")).unwrap();
    std::os::unix::fs::symlink("../pkg/bin/codex", prefix.join("hop/next")).unwrap();
    prefix
}

#[test]
fn every_entry_hop_parent_is_checked_and_snapshotted() {
    let base = temp("hop-ok");
    let prefix = hop_layout(&base);
    assert!(detect(std::slice::from_ref(&prefix), &Accept).is_ok());
    let _ = fs::remove_dir_all(&base);

    let base = temp("hop-world-write");
    let prefix = hop_layout(&base);
    let mut mode = fs::metadata(prefix.join("hop")).unwrap().permissions();
    mode.set_mode(0o777);
    fs::set_permissions(prefix.join("hop"), mode).unwrap();
    assert_eq!(detect(std::slice::from_ref(&prefix), &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn npm_vendor_ancestor_symlink_and_candidate_canonical_mismatch_are_refused() {
    let base = temp("npm-vendor-link");
    let (prefix, native) = npm_layout(&base, false);
    let other = prefix.join("lib/node_modules/@openai/other");
    fs::create_dir_all(&other).unwrap();
    package(&other, InstallKind::NpmNative);
    fs::remove_dir_all(&native).unwrap();
    std::os::unix::fs::symlink(&other, &native).unwrap();
    assert_eq!(detect(std::slice::from_ref(&prefix), &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn revalidation_refuses_an_entry_swap_during_verify() {
    let base = temp("reval-entry-swap");
    let (prefix, _pkg) = homebrew_layout(&base);
    let checked = detect(std::slice::from_ref(&prefix), &Accept).unwrap();
    let second = prefix.join("Caskroom/codex/0.177.2");
    fs::create_dir_all(&second).unwrap();
    package(&second, InstallKind::Native);
    let swap = SwapEntry { path: prefix.join("bin/codex"), target: second.join("bin/codex"), once: Cell::new(false) };
    assert_eq!(checked.revalidate(&swap), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn malformed_codesign_flags_are_refused() {
    let root = temp("flags-syntax");
    package(&root, InstallKind::Native);
    for bad in [
        "Identifier=codex\nTeamIdentifier=2DC432GLL2\nCodeDirectory v=1 flags=0x10000GARBAGE\n",
        "Identifier=codex\nTeamIdentifier=2DC432GLL2\nCodeDirectory v=1 flags=0x10000 flags=0x0\n",
        "Identifier=codex\nTeamIdentifier=2DC432GLL2\nCodeDirectory v=1 flags=0x10000(runtime) flags=0x0\n",
        "Identifier=codex\nTeamIdentifier=2DC432GLL2\nCodeDirectory v=1 flags=0x10000(runtime)junk\n",
        "Identifier=codex\nTeamIdentifier=2DC432GLL2\nCodeDirectory v=1 flags=0x10000(\n",
    ] {
        let fake = std::rc::Rc::new(FakeCodesign::new(true, bad));
        let signer = SystemSigner::with_runner(Box::new(fake));
        signer.begin(Instant::now() + PACKAGE_TIMEOUT);
        assert_eq!(signer.verify(&root.join("bin/codex"), "codex"), Err(Error::Unsafe), "{bad:?}");
    }
    let ok = "Identifier=codex\nTeamIdentifier=2DC432GLL2\nCodeDirectory v=1 flags=0x10000(runtime) hashes=1\n";
    let fake = std::rc::Rc::new(FakeCodesign::new(true, ok));
    let signer = SystemSigner::with_runner(Box::new(fake));
    signer.begin(Instant::now() + PACKAGE_TIMEOUT);
    assert!(signer.verify(&root.join("bin/codex"), "codex").is_ok());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn expired_deadline_is_refused_before_spawn() {
    let _guard = TEST_RUN_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let out = run_bounded(Command::new("/usr/bin/env"), Instant::now() - Duration::from_millis(1), 1024, &[]);
    assert!(out.is_err());
}

struct SwapEntry {
    path: PathBuf,
    target: PathBuf,
    once: Cell<bool>,
}

impl Signer for SwapEntry {
    fn verify(&self, _: &Path, _: &str) -> Result<(), Error> {
        if !self.once.replace(true) {
            fs::remove_file(&self.path).unwrap();
            std::os::unix::fs::symlink(&self.target, &self.path).unwrap();
        }
        Ok(())
    }
}

struct DeadlineCodesign {
    seen: RefCell<Vec<Duration>>,
    display: Vec<u8>,
}

impl CodesignRunner for DeadlineCodesign {
    fn run(&self, args: &[&str], deadline: Instant) -> Result<CommandOutput, Error> {
        self.seen.borrow_mut().push(deadline.saturating_duration_since(Instant::now()));
        let (code, stderr) =
            if args.first() == Some(&"--verify") { (0, Vec::new()) } else { (0, self.display.clone()) };
        Ok(CommandOutput {
            status: std::process::ExitStatus::from_raw(code << 8),
            stdout: Vec::new(),
            stderr,
            bytes: 0,
        })
    }
}

#[test]
fn every_codesign_call_is_capped_at_three_seconds() {
    let root = temp("signer-cap");
    package(&root, InstallKind::Native);
    let fake = std::rc::Rc::new(DeadlineCodesign {
        seen: RefCell::new(Vec::new()),
        display: display("10000", "codex", TEAM).into_bytes(),
    });
    let signer = SystemSigner::with_runner(Box::new(fake.clone()));
    signer.begin(Instant::now() + Duration::from_secs(10));
    signer.verify(&root.join("bin/codex"), "codex").unwrap();
    assert!(!fake.seen.borrow().is_empty());
    assert!(fake.seen.borrow().iter().all(|left| *left <= Duration::from_millis(3100)), "{:?}", fake.seen.borrow());
    let _ = fs::remove_dir_all(&root);
}
