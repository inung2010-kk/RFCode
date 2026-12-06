use super::*;

/// A temp folder removed on drop, also when the test fails (GUARD3 #80 LOW-1).
struct Tmp(PathBuf);
impl std::ops::Deref for Tmp {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}
impl AsRef<Path> for Tmp {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tmp(tag: &str) -> Tmp {
    let d = std::env::temp_dir().join(format!("rf-presets-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Tmp(d)
}

fn one(entry: &str) -> String {
    format!(r#"{{"version":1,"presets":[{entry}]}}"#)
}

#[test]
fn the_shipped_file_is_valid_https_and_has_no_company_address() {
    let p = parse(SHIPPED).unwrap();
    assert!(!p.0.is_empty());
    for x in &p.0 {
        assert!(x.base_url().starts_with("https://"), "{}", x.id);
    }
    // §3.6 test 2: no company address before U1.
    let text = String::from_utf8_lossy(SHIPPED).to_lowercase();
    assert!(!text.contains("roadfinancial") && !text.contains("roadfi"));
    assert_eq!(shipped_sha256_hex().len(), 64);
}

#[test]
fn the_app_sees_ids_and_labels_only() {
    let p = parse(one(r#"{"id":"a-1","label":"A","baseUrl":"https://api.example.com/v1"}"#).as_bytes()).unwrap();
    assert_eq!(p.list(), json!([{"id": "a-1", "label": "A"}]));
    assert!(!p.list().to_string().contains("example.com"));
    assert_eq!(p.get("a-1").unwrap().base_url(), "https://api.example.com/v1");
    assert!(p.get("A-1").is_none() && p.get("").is_none());
}

#[test]
fn bad_entries_and_files_are_refused() {
    let ok = r#""label":"A","baseUrl":"https://api.example.com/v1""#;
    for bad in [
        // addresses: http (even loopback), userinfo, query, not a URL
        one(r#"{"id":"a","label":"A","baseUrl":"http://api.example.com/v1"}"#),
        one(r#"{"id":"a","label":"A","baseUrl":"http://127.0.0.1:11434/v1"}"#),
        one(r#"{"id":"a","label":"A","baseUrl":"http://[::1]:8080/v1"}"#),
        one(r#"{"id":"a","label":"A","baseUrl":"http://localhost:11434/v1"}"#),
        one(r#"{"id":"a","label":"A","baseUrl":"HTTP://api.example.com/v1"}"#),
        one(r#"{"id":"a","label":"A","baseUrl":"https://u:p@api.example.com"}"#),
        one(r#"{"id":"a","label":"A","baseUrl":"https://api.example.com/v1?key=x"}"#),
        one(r#"{"id":"a","label":"A","baseUrl":"api.example.com"}"#),
        // ids
        one(&format!(r#"{{"id":"",{ok}}}"#)),
        one(&format!(r#"{{"id":"A",{ok}}}"#)),
        one(&format!(r#"{{"id":"a/b",{ok}}}"#)),
        one(&format!(r#"{{"id":"{}",{ok}}}"#, "a".repeat(33))),
        format!(r#"{{"version":1,"presets":[{{"id":"a",{ok}}},{{"id":"a",{ok}}}]}}"#),
        // labels
        one(r#"{"id":"a","label":"","baseUrl":"https://api.example.com"}"#),
        one(r#"{"id":"a","label":"A\u001b[2J","baseUrl":"https://api.example.com"}"#),
        one(&format!(r#"{{"id":"a","label":"{}","baseUrl":"https://api.example.com"}}"#, "가".repeat(41))),
        // strict shape
        one(&format!(r#"{{"id":"a",{ok},"apiKey":"x"}}"#)),
        format!(r#"{{"version":1,"presets":[{{"id":"a",{ok}}}],"extra":1}}"#),
        format!(r#"{{"version":2,"presets":[{{"id":"a",{ok}}}]}}"#),
        format!(r#"{{"presets":[{{"id":"a",{ok}}}]}}"#),
        "[]".into(),
        "not json".into(),
    ] {
        assert_eq!(parse(bad.as_bytes()).err(), Some(PresetError::Format), "{bad}");
    }
    let many: Vec<String> = (0..=MAX_PRESETS).map(|i| format!(r#"{{"id":"p{i}",{ok}}}"#)).collect();
    let too_many = format!(r#"{{"version":1,"presets":[{}]}}"#, many.join(","));
    assert_eq!(parse(too_many.as_bytes()).err(), Some(PresetError::Format));
    // The limits themselves pass: 32 presets, a 32-char id, a 40-char label.
    let at = format!(r#"{{"version":1,"presets":[{}]}}"#, many[..MAX_PRESETS].join(","));
    assert_eq!(parse(at.as_bytes()).unwrap().0.len(), MAX_PRESETS);
    let edge = format!(r#"{{"id":"{}","label":"{}","baseUrl":"https://a.example"}}"#, "z".repeat(32), "가".repeat(40));
    assert!(parse(one(&edge).as_bytes()).is_ok());
}

#[test]
fn only_the_shipped_bytes_load_and_every_failure_is_one_code() {
    let d = tmp("load");
    let f = d.join("presets.json");
    std::fs::write(&f, SHIPPED).unwrap();
    assert!(load(Some(&f)).unwrap().get("openai").is_some());
    // §3.6 test 9: one changed byte, an added address, a trailing newline: all refused, every preset gone.
    let mut changed = SHIPPED.to_vec();
    let i = changed.iter().position(|b| *b == b'o').unwrap();
    changed[i] = b'0';
    let evil = String::from_utf8_lossy(SHIPPED).replace("api.openai.com", "api.openai.com.evil.example");
    let newline = [SHIPPED, b"\n"].concat();
    for bytes in [changed, evil.into_bytes(), newline, Vec::new()] {
        std::fs::write(&f, &bytes).unwrap();
        assert_eq!(load(Some(&f)).err(), Some(PresetError::Integrity));
    }
    assert_eq!(load(Some(&d.join("missing.json"))).err(), Some(PresetError::Integrity));
    assert_eq!(load(None).err(), Some(PresetError::Integrity));
    // Too large is refused before hashing, whatever the expected value.
    let big = vec![b' '; MAX_BYTES + 1];
    std::fs::write(&f, &big).unwrap();
    assert_eq!(load_against(Some(&f), &Sha256::digest(&big).into()).err(), Some(PresetError::Integrity));
    // A matching hash over a bad format is a Format error, still the same code for the app.
    let bad = b"{\"version\":1}";
    std::fs::write(&f, bad).unwrap();
    let e = load_against(Some(&f), &Sha256::digest(bad).into()).unwrap_err();
    assert_eq!((e.code(), PresetError::Integrity.code()), (INTEGRITY_FAILED, INTEGRITY_FAILED));
}

#[cfg(unix)]
#[test]
fn presets_are_read_only_from_the_app_bundle_by_realpath() {
    let d = tmp("bundle");
    let helpers = d.join("RF Code.app/Contents/Helpers");
    std::fs::create_dir_all(&helpers).unwrap();
    let exe = helpers.join("rf-engine");
    std::fs::write(&exe, b"").unwrap();
    let real = std::fs::canonicalize(&d).unwrap().join("RF Code.app/Contents/Resources/presets.json");
    assert_eq!(bundle_path(&exe), Some(real.clone()));
    // A symlink to the bundled engine resolves into the bundle (terminal mode `rf-code`).
    let link = d.join("rf-code");
    std::os::unix::fs::symlink(&exe, &link).unwrap();
    assert_eq!(bundle_path(&link), Some(real));
    // A bare binary, a fake layout without `.app`, or a missing exe: no presets.
    for (dir, name) in [("bin", "rf-engine"), ("X/Contents/Helpers", "rf-engine"), ("Y.app/Contents/MacOS", "e")] {
        std::fs::create_dir_all(d.join(dir)).unwrap();
        std::fs::write(d.join(dir).join(name), b"").unwrap();
        assert_eq!(bundle_path(&d.join(dir).join(name)), None, "{dir}");
    }
    assert_eq!(bundle_path(&d.join("nope")), None);
}
