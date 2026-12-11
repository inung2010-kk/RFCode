//! Unit tests for the installed-CLI parsers and the r3.1 voice rules. All files are synthetic.

use super::*;

fn header(filetype: u32) -> [u8; 16] {
    let mut h = [0u8; 16];
    h[..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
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

fn package(root: &Path) {
    write_data(&root.join("codex-package.json"));
    fs::write(
        root.join("codex-package.json"),
        format!(
            r#"{{"layoutVersion":1,"version":"0.177.1","target":"{}","variant":"codex","entrypoint":"bin/codex","execServer":"bin/codex-exec-server","resourcesDir":"codex-resources","pathDir":"codex-path"}}"#,
            host_target()
        )
        .as_bytes(),
    )
    .unwrap();
    for p in [
        "bin/codex",
        "bin/codex-exec-server",
        "bin/codex-code-mode-host",
        "codex-path/rg",
        "codex-resources/voice/bin/codex-voice-host",
    ] {
        write_code(&root.join(p), 0x2);
    }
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

fn temp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("rf-codex-cli-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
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
    assert_eq!(parse_status(Some(0), "warn\n", "Logged in using ChatGPT\n"), Err(Error::Unavailable));
    assert_eq!(parse_status(Some(0), "", " warning\nLogged in using ChatGPT\n"), Err(Error::Unavailable));
    assert_eq!(parse_status(Some(1), "", "Error checking login status: x\n"), Err(Error::Unavailable));
    assert_eq!(parse_status(Some(0), "", "Logged in using ChatGPT\r\n"), Err(Error::Unavailable));
}

#[test]
fn voice_rule_accepts_lib_and_plugins_and_rejects_bad_basenames() {
    let root = temp("voice-ok");
    package(&root);
    voice(&root, "codex-resources/voice/lib/libgstapp-1.0.0.dylib", 0x6);
    voice(&root, "codex-resources/voice/plugins/libgstapp.dylib", 0x6);
    let p = check_package(&root, &Accept).unwrap();
    assert_eq!(p.version, Version(0, 177, 1));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn voice_rule_rejects_non_dylib_filetype() {
    let root = temp("voice-type");
    package(&root);
    voice(&root, "codex-resources/voice/lib/libgstapp-1.0.0.dylib", 0x8);
    assert_eq!(check_package(&root, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn voice_rule_rejects_bad_basename_and_duplicate_identifier() {
    let root = temp("voice-bad");
    package(&root);
    voice(&root, "codex-resources/voice/lib/libbad$name.dylib", 0x6);
    assert_eq!(check_package(&root, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("voice-dup");
    package(&root);
    voice(&root, "codex-resources/voice/lib/libgstapp.dylib", 0x6);
    voice(&root, "codex-resources/voice/plugins/libgstapp.dylib", 0x6);
    assert_eq!(check_package(&root, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn signer_rejection_is_fatal() {
    let root = temp("voice-signer");
    package(&root);
    voice(&root, "codex-resources/voice/lib/libgstapp-1.0.0.dylib", 0x6);
    assert_eq!(check_package(&root, &Reject("com.openai.codex.voice.libgstapp-1.0.0.dylib")), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn voice_count_is_bounded() {
    let root = temp("voice-count");
    package(&root);
    for i in 0..=MAX_VOICE_DYLIBS {
        voice(&root, &format!("codex-resources/voice/lib/libx{i}.dylib"), 0x6);
    }
    assert_eq!(check_package(&root, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn voice_rule_accepts_twenty_five_synthetic_dylibs() {
    let root = temp("voice-25");
    package(&root);
    for i in 0..25 {
        voice(&root, &format!("codex-resources/voice/lib/libx{i}.dylib"), 0x6);
    }
    assert!(check_package(&root, &Accept).is_ok());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn code_outside_voice_dirs_and_links_are_refused() {
    let root = temp("voice-outside");
    package(&root);
    write_code(&root.join("codex-resources/evil.dylib"), 0x6);
    assert_eq!(check_package(&root, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("voice-link");
    package(&root);
    let target = root.join("codex-resources/voice/lib/libreal.dylib");
    write_code(&target, 0x6);
    std::os::unix::fs::symlink(&target, root.join("codex-resources/voice/lib/link.dylib")).unwrap();
    assert_eq!(check_package(&root, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);

    let root = temp("voice-hard");
    package(&root);
    let target = root.join("codex-resources/voice/lib/libreal.dylib");
    write_code(&target, 0x6);
    fs::hard_link(&target, root.join("codex-resources/voice/lib/hard.dylib")).unwrap();
    assert_eq!(check_package(&root, &Accept), Err(Error::Unsafe));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn fixed_discovery_uses_homebrew_then_npm_and_never_falls_back_from_a_broken_entry() {
    let base = temp("detect");
    let pkg = base.join("Caskroom/codex/0.177.1");
    fs::create_dir_all(&pkg).unwrap();
    package(&pkg);
    let prefix = base.join("homebrew");
    fs::create_dir_all(prefix.join("bin")).unwrap();
    std::os::unix::fs::symlink(pkg.join("bin/codex"), prefix.join("bin/codex")).unwrap();
    let found = detect(std::slice::from_ref(&prefix), &Accept).unwrap();
    assert_eq!(found.version, Version(0, 177, 1));

    // A dangling first entry is codex_not_found; the valid second prefix is not used.
    let broken = base.join("broken");
    fs::create_dir_all(broken.join("bin")).unwrap();
    std::os::unix::fs::symlink(base.join("missing"), broken.join("bin/codex")).unwrap();
    assert_eq!(detect(&[broken, prefix], &Accept), Err(Error::NotFound));
    let _ = fs::remove_dir_all(&base);
}
