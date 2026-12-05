//! E17c: the shipped engine binary names no company address (RF-ENGINE-ARCH §3.6 test 2, GUARD v1.4 LOW-A).
//! Builds `rf-engine` with the release profile into a separate target dir, then scans every byte of it.

use std::process::Command;

/// Lower-case; matched case-insensitively. Add the RF Code domain here once the CEO picks it (§3.6).
const COMPANY: [&str; 3] = ["roadfinancial", "roadfi", "road financial"];

fn has(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

#[test]
fn the_scan_finds_what_it_looks_for() {
    assert!(has(b"x\0https://API.RoadFi.co.kr/v1\0", "roadfi"));
    assert!(has(b"Road Financial", "road financial"));
    assert!(!has(b"road-fi rf-engine", "roadfi"));
}

#[test]
fn the_release_binary_names_no_company_address() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("e17c-release");
    let st = Command::new(env!("CARGO"))
        .args(["build", "--release", "--locked", "--bin", "rf-engine", "--manifest-path"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .env("CARGO_TARGET_DIR", &dir)
        .env_remove("RF_ENGINE_DEV_UNLOCK")
        .status()
        .unwrap();
    assert!(st.success(), "release build failed");
    let bin = std::fs::read(dir.join("release/rf-engine")).unwrap();
    assert!(bin.len() > 100_000, "not the engine binary: {} bytes", bin.len());
    for word in COMPANY {
        assert!(!has(&bin, word), "release rf-engine contains {word:?}");
    }
}
