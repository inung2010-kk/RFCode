//! Installed Codex CLI (C1): fixed discovery of the user's native `codex`, package/codesign checks,
//! and the strict `--version` / `login status` parsers. C1 is fake-only: the production connection
//! stays locked, but the checks below are the ones the fake runner exercises.

use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Oldest C1 version (§1.5).
pub const MIN_VERSION: Version = Version(0, 174, 0);
/// `codex --version` output cap.
pub const VERSION_MAX_BYTES: usize = 256;
/// `login status` output cap (§5.3.6).
pub const STATUS_MAX_BYTES: usize = 16 * 1024;
/// The flow asks for at most this many voice libraries (§1.4 r3.1).
pub const MAX_VOICE_DYLIBS: usize = 64;
/// Package enumeration limits (§1.3).
pub const MAX_ENTRIES: usize = 256;
pub const MAX_DEPTH: usize = 8;
pub const CODESIGN: &str = "/usr/bin/codesign";
pub const TEAM: &str = "2DC432GLL2";
pub const VOICE_PREFIX: &str = "com.openai.codex.voice.";
pub const PACKAGE_JSON_MAX: u64 = 64 * 1024;
pub const CODESIGN_TIMEOUT: Duration = Duration::from_secs(3);
pub const CODESIGN_MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// Exactly `codex-cli X.Y.Z` with one optional trailing LF (§1.5).
    pub fn parse(out: &str) -> Option<Self> {
        let text = out.strip_suffix('\n').unwrap_or(out);
        if text.contains('\n') || text.contains('\r') {
            return None;
        }
        let rest = text.strip_prefix("codex-cli ")?;
        let mut parts = rest.split('.');
        let mut n = || {
            let p = parts.next()?;
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse::<u32>().ok()
        };
        let v = Self(n()?, n()?, n()?);
        parts.next().is_none().then_some(v)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    Chatgpt,
    ApiKey,
    AccessToken,
    PersonalAccessToken,
    BedrockApiKey,
    BedrockAccessKeys,
    WorkloadIdentity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub signed_in: bool,
    pub method: Option<AuthMethod>,
}

impl Status {
    pub fn signed_out() -> Self {
        Self { signed_in: false, method: None }
    }

    pub fn chatgpt() -> Self {
        Self { signed_in: true, method: Some(AuthMethod::Chatgpt) }
    }

    /// `signedIn <=> authMethod == chatgpt` (§3.3-5).
    pub fn is_consistent(self) -> bool {
        self.signed_in == matches!(self.method, Some(AuthMethod::Chatgpt))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NotFound,
    Unsafe,
    VersionUnsupported,
    Unavailable,
    AuthMethodUnsupported,
}

impl Error {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotFound => "codex_not_found",
            Self::Unsafe => "codex_unsafe",
            Self::VersionUnsupported => "codex_version_unsupported",
            Self::Unavailable => "codex_unavailable",
            Self::AuthMethodUnsupported => "codex_auth_method_unsupported",
        }
    }
}

/// `login status` parser (§1.5). `stdout` must be empty; only stderr is accepted.
pub fn parse_status(exit: Option<i32>, stdout: &str, stderr: &str) -> Result<Status, Error> {
    if !stdout.is_empty() || stderr.len() > STATUS_MAX_BYTES || stderr.contains('\r') {
        return Err(Error::Unavailable);
    }
    let text = stderr.strip_suffix('\n').unwrap_or(stderr);
    if text.is_empty() {
        return Err(Error::Unavailable);
    }
    let lines: Vec<&str> = text.split('\n').collect();
    match exit {
        Some(0) if lines == ["Logged in using ChatGPT"] => Ok(Status::chatgpt()),
        Some(0) if lines == ["Logged in using access token"] => {
            Ok(Status { signed_in: false, method: Some(AuthMethod::AccessToken) })
        }
        Some(0) if lines == ["Logged in using personal access token"] => {
            Ok(Status { signed_in: false, method: Some(AuthMethod::PersonalAccessToken) })
        }
        Some(0) if lines == ["Logged in using Amazon Bedrock API key"] => {
            Ok(Status { signed_in: false, method: Some(AuthMethod::BedrockApiKey) })
        }
        Some(0) if lines == ["Logged in using Amazon Bedrock AWS access keys"] => {
            Ok(Status { signed_in: false, method: Some(AuthMethod::BedrockAccessKeys) })
        }
        Some(0) if lines.first() == Some(&"Logged in using workload identity") => {
            Ok(Status { signed_in: false, method: Some(AuthMethod::WorkloadIdentity) })
        }
        Some(0)
            if lines.len() == 2
                && lines[0].starts_with("API key configured - ")
                && lines[1].starts_with("API key authentication") =>
        {
            Ok(Status { signed_in: false, method: Some(AuthMethod::ApiKey) })
        }
        Some(1) if lines == ["Not logged in"] => Ok(Status::signed_out()),
        _ => Err(Error::Unavailable),
    }
}

/// A checked package: the entry path and metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub root: PathBuf,
    pub entry: PathBuf,
    pub version: Version,
}

/// The codesign side, replaceable in tests (`fake codesign runner`).
pub trait Signer {
    fn verify(&self, path: &Path, identifier: &str) -> Result<(), Error>;
}

/// Fixed path -> identifier table (§1.4). Voice dylibs are matched by the r3.1 rule.
pub fn fixed_identifier(relative: &str) -> Option<&'static str> {
    match relative {
        "bin/codex" => Some("codex"),
        "bin/codex-exec-server" => Some("codex-exec-server"),
        "bin/codex-code-mode-host" => Some("codex-code-mode-host"),
        "codex-path/rg" => Some("com.openai.codex.rg"),
        "codex-resources/voice/bin/codex-voice-host" => Some("com.openai.codex.voice-host"),
        _ => None,
    }
}

fn is_voice_dylib(relative: &str) -> bool {
    (relative.starts_with("codex-resources/voice/lib/") || relative.starts_with("codex-resources/voice/plugins/"))
        && relative.ends_with(".dylib")
}

fn voice_identifier(relative: &str) -> Option<String> {
    if !is_voice_dylib(relative) {
        return None;
    }
    let base = relative.rsplit('/').next()?;
    (!base.is_empty() && base.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b)))
        .then(|| format!("{VOICE_PREFIX}{base}"))
}

fn host_target() -> &'static str {
    #[cfg(target_arch = "aarch64")]
    {
        "aarch64-apple-darwin"
    }
    #[cfg(target_arch = "x86_64")]
    {
        "x86_64-apple-darwin"
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        "unsupported"
    }
}

/// Reads and checks the package, then asks `signer` for every code file. The production lock keeps
/// this off the release path; the fake tests exercise the whole function.
pub fn check_package(root: &Path, signer: &dyn Signer) -> Result<Package, Error> {
    let root = fs::canonicalize(root).map_err(|_| Error::Unsafe)?;
    let root_uid = fs::metadata(&root).map_err(|_| Error::Unsafe)?.uid();
    let meta_path = root.join("codex-package.json");
    let meta = fs::symlink_metadata(&meta_path).map_err(|_| Error::Unsafe)?;
    if !meta.file_type().is_file()
        || meta.len() > PACKAGE_JSON_MAX
        || meta.permissions().mode() & 0o022 != 0
        || (meta.uid() != root_uid && meta.uid() != 0)
    {
        return Err(Error::Unsafe);
    }
    let mut text = String::new();
    fs::File::open(&meta_path)
        .and_then(|f| f.take(PACKAGE_JSON_MAX + 1).read_to_string(&mut text))
        .map_err(|_| Error::Unsafe)?;
    if text.len() as u64 > PACKAGE_JSON_MAX {
        return Err(Error::Unsafe);
    }
    let json: Value = serde_json::from_str(&text).map_err(|_| Error::Unavailable)?;
    let field = |name: &str| json.get(name).and_then(Value::as_str);
    if json.get("layoutVersion").and_then(Value::as_u64) != Some(1)
        || json.get("variant").and_then(Value::as_str) != Some("codex")
        || field("target") != Some(host_target())
        || field("entrypoint") != Some("bin/codex")
        || field("execServer").is_some_and(|v| v != "bin/codex-exec-server")
        || field("resourcesDir") != Some("codex-resources")
        || field("pathDir") != Some("codex-path")
    {
        return Err(Error::VersionUnsupported);
    }
    let version =
        field("version").and_then(|v| Version::parse(&format!("codex-cli {v}"))).ok_or(Error::VersionUnsupported)?;
    if version < MIN_VERSION {
        return Err(Error::VersionUnsupported);
    }
    let entry = root.join("bin/codex");
    let mut code: Vec<(String, String)> = Vec::new();
    let mut voice = 0usize;
    let mut entries = 0usize;
    let mut voice_ids = HashSet::new();
    for dir in ["bin", "codex-path", "codex-resources"] {
        let dir = root.join(dir);
        if !dir.exists() {
            if dir.ends_with("codex-path") || dir.ends_with("codex-resources") {
                return Err(Error::Unsafe);
            }
            continue;
        }
        walk(&root, &dir, 1, &mut entries, &mut code, &mut voice, &mut voice_ids)?;
    }
    let required: &[&str] = if field("execServer") == Some("bin/codex-exec-server") {
        &["bin/codex", "bin/codex-exec-server", "bin/codex-code-mode-host", "codex-path/rg"]
    } else {
        // npm's 0.174.0/0.177.1 vendor metadata omits execServer; the fixed entry/code-mode/rg
        // checks remain. ARCH has not yet folded this npm observation into §1.3.
        &["bin/codex", "bin/codex-code-mode-host", "codex-path/rg"]
    };
    for required in required {
        if !code.iter().any(|(p, _)| p == *required) {
            return Err(Error::Unsafe);
        }
    }
    for (relative, identifier) in &code {
        if !relative.starts_with("codex-resources/voice/") { /* fixed */ }
        signer.verify(&root.join(relative), identifier)?;
    }
    Ok(Package { root, entry, version })
}

fn walk(
    root: &Path,
    dir: &Path,
    depth: usize,
    entries: &mut usize,
    code: &mut Vec<(String, String)>,
    voice: &mut usize,
    voice_ids: &mut HashSet<String>,
) -> Result<(), Error> {
    if depth > MAX_DEPTH {
        return Err(Error::Unsafe);
    }
    let mut children: Vec<PathBuf> =
        fs::read_dir(dir).map_err(|_| Error::Unsafe)?.filter_map(Result::ok).map(|e| e.path()).collect();
    children.sort();
    for path in children {
        *entries += 1;
        if *entries > MAX_ENTRIES {
            return Err(Error::Unsafe);
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|_| Error::Unsafe)?
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => s.to_str(),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        let meta = fs::symlink_metadata(&path).map_err(|_| Error::Unsafe)?;
        if meta.file_type().is_symlink() {
            return Err(Error::Unsafe);
        }
        if meta.is_dir() {
            let root_uid = fs::metadata(root).map_err(|_| Error::Unsafe)?.uid();
            if meta.uid() != root_uid && meta.uid() != 0 {
                return Err(Error::Unsafe);
            }
            walk(root, &path, depth + 1, entries, code, voice, voice_ids)?;
            continue;
        }
        let root_uid = fs::metadata(root).map_err(|_| Error::Unsafe)?.uid();
        if !meta.file_type().is_file()
            || meta.nlink() != 1
            || meta.permissions().mode() & 0o022 != 0
            || (meta.uid() != root_uid && meta.uid() != 0)
        {
            return Err(Error::Unsafe);
        }
        if let Some(identifier) = fixed_identifier(&rel) {
            code.push((rel, identifier.to_string()));
            continue;
        }
        if is_voice_dylib(&rel) {
            *voice += 1;
            if *voice > MAX_VOICE_DYLIBS {
                return Err(Error::Unsafe);
            }
            if macho_filetype(&path) != Some(0x6) {
                return Err(Error::Unsafe);
            }
            let identifier = voice_identifier(&rel).ok_or(Error::Unsafe)?;
            if !voice_ids.insert(identifier.clone()) {
                return Err(Error::Unsafe);
            }
            code.push((rel, identifier));
            continue;
        }
        if is_code(&path, &meta) {
            return Err(Error::Unsafe);
        }
    }
    Ok(())
}

/// Mach-O thin filetype (offset 12). Fat/unknown headers return `None`.
fn macho_filetype(path: &Path) -> Option<u32> {
    let mut header = [0u8; 16];
    fs::File::open(path).and_then(|mut f| f.read_exact(&mut header)).ok()?;
    if !matches!(header[..4], [0xcf, 0xfa, 0xed, 0xfe] | [0xce, 0xfa, 0xed, 0xfe]) {
        return None;
    }
    Some(u32::from_le_bytes([header[12], header[13], header[14], header[15]]))
}

fn is_code(path: &Path, meta: &fs::Metadata) -> bool {
    if meta.permissions().mode() & 0o111 != 0 || path.extension().is_some_and(|e| e == "dylib") {
        return true;
    }
    let mut magic = [0u8; 4];
    fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic)).ok().is_some_and(|_| {
        matches!(
            magic,
            [0xcf, 0xfa, 0xed, 0xfe] | [0xce, 0xfa, 0xed, 0xfe] | [0xca, 0xfe, 0xba, 0xbe] | [0xca, 0xfe, 0xba, 0xbf]
        )
    })
}

/// The production codesign runner. Fixed argv, fixed env, bounded output and a 3 s deadline.
pub struct SystemSigner;

impl Signer for SystemSigner {
    fn verify(&self, path: &Path, identifier: &str) -> Result<(), Error> {
        let path = path.to_str().ok_or(Error::Unsafe)?;
        let req = format!(
            "=anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"{TEAM}\" and identifier \"{identifier}\""
        );
        let verify = run_codesign(&["--verify", "--strict", "--all-architectures", "--test-requirement", &req, path])?;
        if !verify.status.success() {
            return Err(Error::Unsafe);
        }
        let architecture = if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" };
        let display = run_codesign(&["--display", "--verbose=4", "--architecture", architecture, path])?;
        if !display.status.success() {
            return Err(Error::Unsafe);
        }
        let text = String::from_utf8_lossy(&display.stderr);
        let mut id = None;
        let mut team = None;
        let mut runtime = false;
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("Identifier=") {
                id = Some(v.trim());
            } else if let Some(v) = line.strip_prefix("TeamIdentifier=") {
                team = Some(v.trim());
            } else if line.starts_with("CodeDirectory") && line.contains("flags=0x") {
                runtime |= line.contains("0x10000");
            }
        }
        if id != Some(identifier) || team != Some(TEAM) || !runtime {
            return Err(Error::Unsafe);
        }
        Ok(())
    }
}

fn run_codesign(args: &[&str]) -> Result<std::process::Output, Error> {
    let mut child = Command::new(CODESIGN)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| Error::Unavailable)?;
    let deadline = Instant::now() + CODESIGN_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Unavailable);
            }
        }
    }
    let out = child.wait_with_output().map_err(|_| Error::Unavailable)?;
    if out.stdout.len() + out.stderr.len() > CODESIGN_MAX_BYTES {
        return Err(Error::Unavailable);
    }
    Ok(out)
}

/// The real installed CLI runner (C1 is fake-only; the production lock keeps it unreachable).
pub struct SystemRunner {
    package: Package,
}

impl SystemRunner {
    pub fn new(package: Package) -> Self {
        Self { package }
    }

    fn command(&self, args: &[&str]) -> Result<std::process::Output, Error> {
        let mut cmd = Command::new(&self.package.entry);
        cmd.args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(home) = std::env::var_os("HOME") {
            cmd.env("HOME", home);
        }
        let out = cmd.output().map_err(|_| Error::Unavailable)?;
        if out.stdout.len() + out.stderr.len() > STATUS_MAX_BYTES.max(VERSION_MAX_BYTES) {
            return Err(Error::Unavailable);
        }
        Ok(out)
    }

    pub fn version(&self) -> Result<Version, Error> {
        let out = self.command(&["--version"])?;
        if !out.status.success() {
            return Err(Error::Unavailable);
        }
        let text = std::str::from_utf8(&out.stdout).map_err(|_| Error::Unavailable)?;
        let v = Version::parse(text).ok_or(Error::VersionUnsupported)?;
        (v >= MIN_VERSION).then_some(v).ok_or(Error::VersionUnsupported)
    }

    pub fn status(&self) -> Result<Status, Error> {
        let out = self.command(&["login", "status"])?;
        let stdout = std::str::from_utf8(&out.stdout).map_err(|_| Error::Unavailable)?;
        let stderr = std::str::from_utf8(&out.stderr).map_err(|_| Error::Unavailable)?;
        parse_status(out.status.code(), stdout, stderr)
    }

    pub fn login(&self) -> Result<(), Error> {
        let out = self.command(&["login"])?;
        if out.status.success() {
            Ok(())
        } else {
            Err(Error::Unavailable)
        }
    }
}

#[cfg(test)]
#[path = "codex_cli_tests.rs"]
mod tests;

/// Fixed discovery (§1.3): Homebrew prefix first, then the two npm native candidates. The JS
/// wrapper is never read or executed; only the fixed native `bin/codex` paths are used.
pub fn detect_default(signer: &dyn Signer) -> Result<Package, Error> {
    detect(&[PathBuf::from("/opt/homebrew"), PathBuf::from("/usr/local")], signer)
}

pub fn detect(prefixes: &[PathBuf], signer: &dyn Signer) -> Result<Package, Error> {
    for prefix in prefixes {
        let brew = prefix.join("bin/codex");
        if fs::symlink_metadata(&brew).is_ok() {
            let root = package_root(&brew)?;
            return check_package(&root, signer);
        }
    }
    for prefix in prefixes {
        let anchor = prefix.join("lib/node_modules/@openai/codex");
        let platform = if cfg!(target_arch = "aarch64") { "codex-darwin-arm64" } else { "codex-darwin-x64" };
        let target = host_target();
        let candidates = [
            anchor.join("node_modules/@openai").join(platform).join("vendor").join(target).join("bin/codex"),
            prefix.join("lib/node_modules/@openai").join(platform).join("vendor").join(target).join("bin/codex"),
        ];
        for candidate in candidates {
            if fs::symlink_metadata(&candidate).is_ok() {
                let root = package_root(&candidate)?;
                return check_package(&root, signer);
            }
        }
    }
    Err(Error::NotFound)
}

fn package_root(entry: &Path) -> Result<PathBuf, Error> {
    let resolved = fs::canonicalize(entry).map_err(|_| Error::NotFound)?;
    let bin = resolved.parent().ok_or(Error::Unsafe)?;
    if bin.file_name() != Some(std::ffi::OsStr::new("bin")) {
        return Err(Error::Unsafe);
    }
    let root = bin.parent().ok_or(Error::Unsafe)?.to_path_buf();
    if root.join("bin/codex") != resolved {
        return Err(Error::Unsafe);
    }
    Ok(root)
}
