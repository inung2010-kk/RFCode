//! Claude Code, step 1 (ADR-0002 §5): find the user's own `claude`, check the file before every
//! spawn, and read its version. Nothing is bundled; nothing under `~/.claude*` is read (§6).
//!
//! Errors are codes only (§7): the app shows its own text, never a path or the CLI's output.

use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Oldest supported release (§5.3).
pub const MIN_VERSION: Version = Version(2, 1, 302);
/// `claude --version` must answer within this (§5.3).
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// Bytes of `--version` output we read. Anything longer is refused.
pub const VERSION_MAX_BYTES: usize = 256;
/// Homebrew locations, after the custom path and `~/.local/bin` (§5.1).
pub const SYSTEM_PATHS: &[&str] = &["/opt/homebrew/bin/claude", "/usr/local/bin/claude"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectError {
    /// No candidate exists, or the one found is a script (npm install): show the native install guide.
    NotFound,
    /// The file or a folder above it fails §5.2, or the custom path is not absolute.
    Unsafe,
    /// Older than `MIN_VERSION`, or the version line is not `x.y.z`.
    VersionUnsupported,
    /// `--version` did not start, timed out, exited non-zero or wrote too much.
    Failed,
}

impl DetectError {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotFound => "claude_code_not_found",
            Self::Unsafe => "claude_code_unsafe",
            Self::VersionUnsupported => "claude_code_version_unsupported",
            Self::Failed => "claude_code_failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// The first token of `out`, `x.y.z` in plain digits. A pre-release or build suffix is refused.
    pub fn parse(out: &str) -> Option<Self> {
        let mut it = out.split_whitespace().next()?.split('.');
        let mut n = || it.next().filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))?.parse().ok();
        let v = Self(n()?, n()?, n()?);
        it.next().is_none().then_some(v)
    }
}

/// A checked `claude`: the fully resolved file, and its version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub version: Version,
}

/// Candidates in §5.1 order. No shell profile is sourced, no `PATH` lookup.
pub fn candidates(custom: Option<&Path>, home: &Path, system: &[&str]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = custom.map(Path::to_path_buf).into_iter().collect();
    out.push(home.join(".local/bin/claude"));
    out.extend(system.iter().map(PathBuf::from));
    out
}

/// The first candidate that exists is the one used: if it fails a check we stop there rather
/// than quietly run another `claude` the user did not pick. A dangling link counts as absent.
pub fn detect(custom: Option<&Path>, home: &Path, system: &[&str]) -> Result<Found, DetectError> {
    if custom.is_some_and(|p| !p.is_absolute()) {
        return Err(DetectError::Unsafe);
    }
    for c in candidates(custom, home, system) {
        let Ok(path) = fs::canonicalize(&c) else { continue };
        check(&path, home)?;
        let version = version(&path, home)?;
        return Ok(Found { path, version });
    }
    Err(DetectError::NotFound)
}

/// §5.2, before every spawn: `path` resolved to the end, a regular file owned by this user (the
/// owner of `home`) or root, not group/other writable, every folder above it likewise, Mach-O.
pub fn check(path: &Path, home: &Path) -> Result<(), DetectError> {
    let me = fs::metadata(home).map_err(|_| DetectError::Unsafe)?.uid();
    if !path.is_absolute() || fs::canonicalize(path).ok().as_deref() != Some(path) {
        return Err(DetectError::Unsafe);
    }
    let meta = fs::metadata(path).map_err(|_| DetectError::Unsafe)?;
    if !meta.is_file() {
        return Err(DetectError::Unsafe);
    }
    for p in path.ancestors() {
        let m = fs::metadata(p).map_err(|_| DetectError::Unsafe)?;
        if (m.uid() != me && m.uid() != 0) || m.permissions().mode() & 0o022 != 0 {
            return Err(DetectError::Unsafe);
        }
    }
    let mut magic = [0u8; 4];
    fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic)).map_err(|_| DetectError::Unsafe)?;
    match magic {
        // MH_MAGIC_64, MH_MAGIC (little-endian on disk), FAT_MAGIC, FAT_MAGIC_64.
        [0xcf, 0xfa, 0xed, 0xfe] | [0xce, 0xfa, 0xed, 0xfe] | [0xca, 0xfe, 0xba, 0xbe] | [0xca, 0xfe, 0xba, 0xbf] => {
            Ok(())
        }
        [b'#', b'!', ..] => Err(DetectError::NotFound),
        _ => Err(DetectError::Unsafe),
    }
}

/// Runs `path --version` once: empty environment but `HOME` and a fixed `PATH`, cwd `home`,
/// stdin and stderr closed, `VERSION_TIMEOUT`, at most `VERSION_MAX_BYTES` read.
pub fn version(path: &Path, home: &Path) -> Result<Version, DetectError> {
    let mut child = Command::new(path)
        .arg("--version")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| DetectError::Failed)?;
    let mut out = child.stdout.take().ok_or(DetectError::Failed)?;
    let (tx, rx) = mpsc::channel();
    // A child that leaves a grandchild holding the pipe cannot hold us: we stop waiting at the deadline.
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let r = out.by_ref().take(VERSION_MAX_BYTES as u64 + 1).read_to_end(&mut buf);
        let _ = tx.send(r.map(|_| buf));
    });
    let deadline = Instant::now() + VERSION_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => break None,
        }
    };
    let buf = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    let (Some(status), Ok(Ok(buf))) = (status, buf) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(DetectError::Failed);
    };
    if !status.success() || buf.len() > VERSION_MAX_BYTES {
        return Err(DetectError::Failed);
    }
    let v = std::str::from_utf8(&buf).ok().and_then(Version::parse).ok_or(DetectError::VersionUnsupported)?;
    if v < MIN_VERSION {
        return Err(DetectError::VersionUnsupported);
    }
    Ok(v)
}
