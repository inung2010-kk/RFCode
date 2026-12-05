//! BYOK presets (RF-ENGINE-ARCH §3.6, E13a): the format of `presets.json` and how the engine reads it.
//!
//! - Only the engine reads the file. The app gets `{id, label}` (`Presets::list`, for `_rf/listPresets`, E15);
//!   the address never leaves the engine, and a preset connection is `{presetId, model}` with no `baseUrl`.
//! - Integrity (§3.6 v1.3.1): the build embeds `presets/presets.json`; its SHA-256 is the expected value, and
//!   the file read at run time must hash to it, every time. Any mismatch, a missing file, or a file outside a
//!   `.app` refuses every preset (`preset_integrity_failed`). Direct base-URL connections are not affected.
//! - Format v1, strict (unknown fields refused): `{"version":1,"presets":[{"id","label","baseUrl"}]}`.
//!   `id` is 1-32 of `a-z 0-9 -`, unique; `label` 1-40 chars, no control chars; `baseUrl` https only
//!   (`connection_url::classify`), so no userinfo, query or fragment. At most 32 presets, 64 KiB.
//! - Only public provider addresses go in the file; no company address before U1 (§3.6 test 2).

use crate::connection_url::{classify, BaseUrl};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The file the build ships (S1 copies it to `Contents/Resources/presets.json`).
const SHIPPED: &[u8] = include_bytes!("../presets/presets.json");
pub const MAX_BYTES: usize = 64 * 1024;
pub const MAX_PRESETS: usize = 32;
/// The §3 error code for every integrity failure.
pub const INTEGRITY_FAILED: &str = "preset_integrity_failed";

#[derive(Debug, PartialEq, Eq)]
pub enum PresetError {
    /// Missing, unreadable, too large, outside a `.app`, or not the shipped bytes.
    Integrity,
    /// Hashes match but the content breaks the format (a build error; the shipped file is tested).
    Format,
}

impl PresetError {
    pub fn code(&self) -> &'static str {
        INTEGRITY_FAILED
    }
}

#[derive(Debug)]
pub struct Preset {
    pub id: String,
    pub label: String,
    base_url: String,
}

impl Preset {
    /// The https address. Crate only: it is never sent to the app. Used by the preset branch of
    /// `_rf/setConnection` (E13b) and `rf-code connect --preset` (E17b), not yet wired.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }
}

#[derive(Debug)]
pub struct Presets(Vec<Preset>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileV1 {
    version: u32,
    presets: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Entry {
    id: String,
    label: String,
    base_url: String,
}

/// Hex SHA-256 of the shipped file, for the packaging check (S1b, BUILD).
pub fn shipped_sha256_hex() -> String {
    Sha256::digest(SHIPPED).iter().map(|b| format!("{b:02x}")).collect()
}

/// `<x>.app/Contents/Resources/presets.json` for an engine at `<x>.app/Contents/Helpers/<exe>`, by realpath.
/// Anything else (a bare binary, a symlink farm outside a bundle) has no presets.
pub fn bundle_path(exe: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(exe).ok()?;
    let helpers = real.parent()?;
    let contents = helpers.parent()?;
    let app = contents.parent()?;
    let named = |p: &Path, n: &str| p.file_name().is_some_and(|f| f == n);
    let is_app = app.extension().is_some_and(|e| e == "app");
    (named(helpers, "Helpers") && named(contents, "Contents") && is_app)
        .then(|| contents.join("Resources").join("presets.json"))
}

/// Reads `path` and accepts it only if it is byte-for-byte what the build shipped (by SHA-256).
pub fn load(path: Option<&Path>) -> Result<Presets, PresetError> {
    load_against(path, &Sha256::digest(SHIPPED).into())
}

fn load_against(path: Option<&Path>, expected: &[u8; 32]) -> Result<Presets, PresetError> {
    let bytes = read_capped(path.ok_or(PresetError::Integrity)?)?;
    let got: [u8; 32] = Sha256::digest(&bytes).into();
    if &got != expected {
        return Err(PresetError::Integrity);
    }
    parse(&bytes)
}

fn read_capped(path: &Path) -> Result<Vec<u8>, PresetError> {
    use std::io::Read;
    let f = std::fs::File::open(path).map_err(|_| PresetError::Integrity)?;
    let mut bytes = Vec::new();
    f.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|_| PresetError::Integrity)?;
    if bytes.len() > MAX_BYTES {
        return Err(PresetError::Integrity);
    }
    Ok(bytes)
}

/// The v1 format check. Public so the shipped file and fixtures can be checked without the hash.
pub fn parse(bytes: &[u8]) -> Result<Presets, PresetError> {
    let file: FileV1 = serde_json::from_slice(bytes).map_err(|_| PresetError::Format)?;
    if file.version != 1 || file.presets.len() > MAX_PRESETS {
        return Err(PresetError::Format);
    }
    let mut out: Vec<Preset> = Vec::with_capacity(file.presets.len());
    for e in file.presets {
        let id_ok = (1..=32).contains(&e.id.len())
            && e.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        let n = e.label.chars().count();
        let label_ok = (1..=40).contains(&n) && !e.label.chars().any(char::is_control);
        let unique = out.iter().all(|p| p.id != e.id);
        if !(id_ok && label_ok && unique && classify(&e.base_url) == Some(BaseUrl::Https)) {
            return Err(PresetError::Format);
        }
        out.push(Preset { id: e.id, label: e.label, base_url: e.base_url });
    }
    Ok(Presets(out))
}

impl Presets {
    pub fn get(&self, id: &str) -> Option<&Preset> {
        self.0.iter().find(|p| p.id == id)
    }

    /// What the app may see: `[{id, label}]`, in file order, no addresses.
    pub fn list(&self) -> Value {
        Value::Array(self.0.iter().map(|p| json!({"id": p.id, "label": p.label})).collect())
    }
}

#[cfg(test)]
#[path = "presets_tests.rs"]
mod tests;
