//! Installed Codex CLI (C1): fixed discovery of the user's native `codex`, strict package and
//! codesign checks, and the status-only bounded coordinator. C1 never starts `codex login`; the
//! production connection stays locked, and the fake runner exercises the same coordinator.

use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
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
pub const PACKAGE_TIMEOUT: Duration = Duration::from_secs(10);
pub const PACKAGE_MAX_OUTPUT: usize = 256 * 1024;
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(10);
pub const STATUS_TOTAL_TIMEOUT: Duration = Duration::from_secs(25);
/// macOS `O_NOFOLLOW`; the module is built for unix, but only macOS is a product target.
#[cfg(target_os = "macos")]
const O_NOFOLLOW: i32 = 0x0100;
#[cfg(not(target_os = "macos"))]
const O_NOFOLLOW: i32 = 0;
const SCRATCH_PREFIX: &str = "rf-codex-scratch";
const MAX_ARCHES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// Exactly `codex-cli X.Y.Z` with one optional trailing LF (§1.5). Each component is canonical
    /// stable semver: one `0`, or `1..9` followed by digits.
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
            if p.len() > 1 && p.starts_with('0') {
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
    if stderr.bytes().any(|b| b == 0 || (b < 0x20 && b != b'\n')) {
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
        Some(0)
            if lines.first() == Some(&"Logged in using workload identity")
                && lines.len() <= 4
                && lines.iter().all(|line| line.len() <= 256) =>
        {
            Ok(Status { signed_in: false, method: Some(AuthMethod::WorkloadIdentity) })
        }
        Some(0)
            if lines.len() == 2
                && lines[0].starts_with("API key configured - ")
                && lines[0].len() <= 128
                && lines[1] == "API key authentication is enabled" =>
        {
            Ok(Status { signed_in: false, method: Some(AuthMethod::ApiKey) })
        }
        Some(1) if lines == ["Not logged in"] => Ok(Status::signed_out()),
        _ => Err(Error::Unavailable),
    }
}

/// Where discovery found the package; metadata can never claim this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    /// Homebrew/Caskroom or an in-prefix native package entry.
    Native,
    /// The official npm JS wrapper's fixed native package.
    NpmNative,
}

/// A checked package: the entry path, its version and the identity snapshot used for revalidation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub root: PathBuf,
    pub entry: PathBuf,
    pub version: Version,
    pub install: InstallKind,
    snapshot: Snapshot,
}

impl Package {
    pub fn version(&self) -> Version {
        self.version
    }

    /// Discovery provenance, kept separately from the public launch fields for C2's fresh check.
    pub(super) fn discovery_origin(&self) -> (InstallKind, &Path) {
        (self.snapshot.install, &self.snapshot.entry_link)
    }

    /// C2 fresh-check equality uses the same stable shared-ancestor identities as revalidate.
    /// Package-owned entries and every launch/provenance field still require exact equality.
    pub(super) fn same_discovery(&self, other: &Self) -> bool {
        self.root == other.root
            && self.entry == other.entry
            && self.version == other.version
            && self.install == other.install
            && self.snapshot.install == other.snapshot.install
            && self.snapshot.ancestor_roots == other.snapshot.ancestor_roots
            && same_ancestors(&self.snapshot.ancestors, &other.snapshot.ancestors)
            && self.snapshot.scan == other.snapshot.scan
            && self.snapshot.entry_link == other.snapshot.entry_link
            && self.snapshot.entry_chain == other.snapshot.entry_chain
            && self.snapshot.package_chain == other.snapshot.package_chain
    }

    /// §1.3-4 / §1.4: re-read the package and verify every code file immediately before a run.
    pub fn revalidate(&self, signer: &dyn Signer) -> Result<(), Error> {
        self.revalidate_until(signer, Instant::now() + PACKAGE_TIMEOUT)
    }

    fn revalidate_until(&self, signer: &dyn Signer, deadline: Instant) -> Result<(), Error> {
        let ancestors = collect_ancestors(&self.snapshot.ancestor_roots, deadline)?;
        if !same_ancestors(&ancestors, &self.snapshot.ancestors) {
            return Err(Error::Unsafe);
        }
        let entry = resolve_entry(&self.snapshot.entry_link)?;
        if entry != self.snapshot.entry_chain {
            return Err(Error::Unsafe);
        }
        let package = resolve_entry(&self.root.join("bin/codex"))?;
        if package != self.snapshot.package_chain {
            return Err(Error::Unsafe);
        }
        let scan = scan_package(&self.root, self.install, deadline)?;
        if scan != self.snapshot.scan {
            return Err(Error::Unsafe);
        }
        signer.begin(deadline);
        for (relative, identifier) in &scan.code {
            signer.verify(&self.root.join(relative), identifier)?;
        }
        let after = scan_package(&self.root, self.install, deadline)?;
        if after != scan {
            return Err(Error::Unsafe);
        }
        if time_left(deadline).is_none() {
            return Err(Error::Unavailable);
        }
        let ancestors = collect_ancestors(&self.snapshot.ancestor_roots, deadline)?;
        if !same_ancestors(&ancestors, &self.snapshot.ancestors) {
            return Err(Error::Unsafe);
        }
        if resolve_entry(&self.snapshot.entry_link)? != self.snapshot.entry_chain {
            return Err(Error::Unsafe);
        }
        if resolve_entry(&self.root.join("bin/codex"))? != self.snapshot.package_chain {
            return Err(Error::Unsafe);
        }
        Ok(())
    }
}

/// The codesign side, replaceable in tests (`fake codesign runner`).
pub trait Signer {
    /// Set the budget shared by all code files of one package check. The fake ignores it.
    fn begin(&self, _deadline: Instant) {}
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

/// The r3.1 voice rule: exactly the two fixed directories, one path component, 1..=128 ASCII
/// `[A-Za-z0-9._+-]`, no leading dot, `.dylib` suffix.
fn voice_basename(relative: &str) -> Option<&str> {
    let base = relative
        .strip_prefix("codex-resources/voice/lib/")
        .or_else(|| relative.strip_prefix("codex-resources/voice/plugins/"))?;
    if base.contains('/') || base.len() > 128 || base.starts_with('.') || !base.ends_with(".dylib") {
        return None;
    }
    if !base.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b)) {
        return None;
    }
    Some(base)
}

fn voice_identifier(relative: &str) -> Option<String> {
    voice_basename(relative).map(|base| format!("{VOICE_PREFIX}{base}"))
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

fn host_arch() -> Arch {
    #[cfg(target_arch = "aarch64")]
    {
        Arch::Arm64
    }
    #[cfg(target_arch = "x86_64")]
    {
        Arch::X86_64
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        Arch::Other
    }
}

/// Reads, checks, signs and snapshots a package. `entry_link` is the fixed prefix entry that led
/// here (`P/bin/codex`), so a late swap of that link is covered too.
pub fn check_package(
    root: &Path,
    install: InstallKind,
    entry_link: &Path,
    signer: &dyn Signer,
) -> Result<Package, Error> {
    let deadline = Instant::now() + PACKAGE_TIMEOUT;
    let root = fs::canonicalize(root).map_err(|_| Error::Unsafe)?;
    let entry_link = entry_link.to_path_buf();
    let entry_chain = resolve_entry(&entry_link)?;
    let package_entry = root.join("bin/codex");
    let package_chain = resolve_entry(&package_entry)?;
    if package_chain.final_path != package_entry {
        return Err(Error::Unsafe);
    }
    if install == InstallKind::Native && entry_chain.final_path != package_chain.final_path {
        return Err(Error::Unsafe);
    }
    let mut roots = vec![root.clone()];
    roots.extend(entry_chain.ancestor_roots.iter().cloned());
    roots.extend(package_chain.ancestor_roots.iter().cloned());
    roots.sort();
    roots.dedup();
    let ancestors = collect_ancestors(&roots, deadline)?;
    let scan = scan_package(&root, install, deadline)?;
    signer.begin(deadline);
    for (relative, identifier) in &scan.code {
        signer.verify(&root.join(relative), identifier)?;
    }
    let after = scan_package(&root, install, deadline)?;
    if after != scan {
        return Err(Error::Unsafe);
    }
    let ancestors_after = collect_ancestors(&roots, deadline)?;
    if !same_ancestors(&ancestors_after, &ancestors) {
        return Err(Error::Unsafe);
    }
    if resolve_entry(&entry_link)? != entry_chain || resolve_entry(&package_entry)? != package_chain {
        return Err(Error::Unsafe);
    }
    if time_left(deadline).is_none() {
        return Err(Error::Unavailable);
    }
    Ok(Package {
        root: root.clone(),
        entry: package_entry,
        version: scan.metadata_version,
        install,
        snapshot: Snapshot { install, ancestor_roots: roots, ancestors, scan, entry_link, entry_chain, package_chain },
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    install: InstallKind,
    ancestor_roots: Vec<PathBuf>,
    ancestors: Vec<(PathBuf, Identity)>,
    scan: Scan,
    entry_link: PathBuf,
    entry_chain: EntryChain,
    package_chain: EntryChain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EntryChain {
    path: PathBuf,
    final_path: PathBuf,
    final_id: Identity,
    hops: Vec<EntryHop>,
    ancestor_roots: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EntryHop {
    path: PathBuf,
    id: Identity,
    target: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Scan {
    metadata_version: Version,
    metadata_id: Identity,
    dirs: Vec<DirSnap>,
    files: Vec<FileSnap>,
    code: Vec<(String, String)>,
    entries: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DirSnap {
    relative: String,
    id: Identity,
    names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileSnap {
    relative: String,
    id: Identity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Identity {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    nlink: u64,
    size: u64,
    mtime: i64,
    mtime_ns: i64,
    ctime: i64,
    ctime_ns: i64,
}

fn identity(m: &fs::Metadata) -> Identity {
    Identity {
        dev: m.dev(),
        ino: m.ino(),
        mode: m.mode(),
        uid: m.uid(),
        gid: m.gid(),
        nlink: m.nlink(),
        size: m.size(),
        mtime: m.mtime(),
        mtime_ns: m.mtime_nsec(),
        ctime: m.ctime(),
        ctime_ns: m.ctime_nsec(),
    }
}

/// Ancestor directories outside the package are shared (the OS temp parent, `/var`). Their mtime,
/// ctime, size and nlink move with unrelated activity, so only the stable inode/mode/owner tuple is
/// compared. The package's own directories are covered by `Scan` with the full identity.
fn ancestor_same(a: &(PathBuf, Identity), b: &(PathBuf, Identity)) -> bool {
    a.0 == b.0
        && a.1.dev == b.1.dev
        && a.1.ino == b.1.ino
        && a.1.mode == b.1.mode
        && a.1.uid == b.1.uid
        && a.1.gid == b.1.gid
}

fn same_ancestors(a: &[(PathBuf, Identity)], b: &[(PathBuf, Identity)]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(left, right)| ancestor_same(left, right))
}

fn time_left(deadline: Instant) -> Option<Duration> {
    deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())
}

fn euid() -> Result<u32, Error> {
    static EUID: OnceLock<Result<u32, Error>> = OnceLock::new();
    *EUID.get_or_init(|| {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        for _ in 0..4 {
            let path = base.join(format!(".rf-euid-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
                Ok(file) => {
                    let uid = file.metadata().map(|m| m.uid()).map_err(|_| Error::Unsafe)?;
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Ok(uid);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(Error::Unsafe),
            }
        }
        Err(Error::Unsafe)
    })
}

fn under_homebrew_prefix(path: &Path) -> bool {
    path.starts_with("/opt/homebrew") || path.starts_with("/usr/local")
}

fn dir_mode_ok(path: &Path, mode: u32, gid: u32) -> bool {
    if mode & 0o002 != 0 {
        return false;
    }
    // The only group-write exception: admin gid 80 under the two fixed Homebrew prefixes.
    mode & 0o020 == 0 || (gid == 80 && under_homebrew_prefix(path))
}

fn check_dir(path: &Path, meta: &fs::Metadata) -> Result<(), Error> {
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(Error::Unsafe);
    }
    let euid = euid()?;
    if meta.uid() != euid && meta.uid() != 0 {
        return Err(Error::Unsafe);
    }
    if !dir_mode_ok(path, meta.permissions().mode(), meta.gid()) {
        return Err(Error::Unsafe);
    }
    Ok(())
}

fn check_file(meta: &fs::Metadata) -> Result<(), Error> {
    if !meta.file_type().is_file() || meta.nlink() != 1 {
        return Err(Error::Unsafe);
    }
    let euid = euid()?;
    if meta.uid() != euid && meta.uid() != 0 {
        return Err(Error::Unsafe);
    }
    if meta.permissions().mode() & 0o022 != 0 {
        return Err(Error::Unsafe);
    }
    Ok(())
}

/// Checks lexical and canonical ancestors. The package root and the prefix link parent are passed
/// explicitly by the caller; every component must be an owned, non-other-writable directory.
fn collect_ancestors(roots: &[PathBuf], deadline: Instant) -> Result<Vec<(PathBuf, Identity)>, Error> {
    let mut out: Vec<(PathBuf, Identity)> = Vec::new();
    for root in roots {
        if time_left(deadline).is_none() {
            return Err(Error::Unavailable);
        }
        if !root.is_absolute() {
            return Err(Error::Unsafe);
        }
        let mut lexical = PathBuf::from("/");
        let mut push = |path: &Path, meta: &fs::Metadata| {
            let id = identity(meta);
            if !out.iter().any(|(p, _)| p == path) {
                out.push((path.to_path_buf(), id));
            }
        };
        push(&lexical, &fs::symlink_metadata(&lexical).map_err(|_| Error::Unsafe)?);
        for component in root.components().skip(1) {
            let Component::Normal(name) = component else {
                return Err(Error::Unsafe);
            };
            lexical.push(name);
            let meta = fs::symlink_metadata(&lexical).map_err(|_| Error::Unsafe)?;
            if meta.file_type().is_symlink() {
                let target = fs::canonicalize(&lexical).map_err(|_| Error::Unsafe)?;
                let target_meta = fs::symlink_metadata(&target).map_err(|_| Error::Unsafe)?;
                check_dir(&target, &target_meta)?;
                push(&lexical, &meta);
            } else if meta.is_dir() {
                check_dir(&lexical, &meta)?;
                push(&lexical, &meta);
            } else if lexical != *root {
                return Err(Error::Unsafe);
            }
        }
        let canonical = fs::canonicalize(root).map_err(|_| Error::Unsafe)?;
        let mut current = PathBuf::from("/");
        let meta = fs::symlink_metadata(&current).map_err(|_| Error::Unsafe)?;
        check_dir(&current, &meta)?;
        push(&current, &meta);
        for component in canonical.components().skip(1) {
            let Component::Normal(name) = component else {
                return Err(Error::Unsafe);
            };
            current.push(name);
            let meta = fs::symlink_metadata(&current).map_err(|_| Error::Unsafe)?;
            check_dir(&current, &meta)?;
            push(&current, &meta);
        }
    }
    Ok(out)
}

/// Lexically removes `.`/`..` without following a symlink. Fixed package links use simple
/// relative targets; this keeps every hop's parent a normal component for ancestor checks.
fn lexical(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => out.push(name),
            Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

/// Resolves a fixed entry through at most 16 links and returns every hop and ancestor directory.
/// A dangling link is `NotFound` (no silent fallback); a link loop or a non-file target is `Unsafe`.
fn resolve_entry(path: &Path) -> Result<EntryChain, Error> {
    if !path.is_absolute() {
        return Err(Error::Unsafe);
    }
    let mut current = path.to_path_buf();
    let mut hops = Vec::new();
    let mut ancestor_roots = Vec::new();
    for _ in 0..16 {
        let parent = current.parent().ok_or(Error::Unsafe)?.to_path_buf();
        ancestor_roots.push(parent.clone());
        let meta = fs::symlink_metadata(&current).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::NotFound
            } else {
                Error::Unsafe
            }
        })?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&current).map_err(|_| Error::Unsafe)?;
            let next = if target.is_absolute() { target } else { parent.join(target) };
            let next = lexical(&next).ok_or(Error::Unsafe)?;
            hops.push(EntryHop { path: current.clone(), id: identity(&meta), target: next.clone() });
            current = next;
            continue;
        }
        if !meta.file_type().is_file() {
            return Err(Error::Unsafe);
        }
        check_file(&meta)?;
        let final_path = fs::canonicalize(&current).map_err(|_| Error::Unsafe)?;
        let final_meta = fs::metadata(&final_path).map_err(|_| Error::Unsafe)?;
        if !final_meta.file_type().is_file() {
            return Err(Error::Unsafe);
        }
        check_file(&final_meta)?;
        ancestor_roots.push(final_path.parent().ok_or(Error::Unsafe)?.to_path_buf());
        ancestor_roots.sort();
        ancestor_roots.dedup();
        return Ok(EntryChain {
            path: path.to_path_buf(),
            final_path,
            final_id: identity(&final_meta),
            hops,
            ancestor_roots,
        });
    }
    Err(Error::Unsafe)
}

fn package_root(entry: &Path) -> Result<PathBuf, Error> {
    let bin = entry.parent().ok_or(Error::Unsafe)?;
    if bin.file_name() != Some(std::ffi::OsStr::new("bin")) {
        return Err(Error::Unsafe);
    }
    let root = bin.parent().ok_or(Error::Unsafe)?.to_path_buf();
    let canonical = fs::canonicalize(&root).map_err(|_| Error::Unsafe)?;
    if canonical.join("bin/codex") != entry {
        return Err(Error::Unsafe);
    }
    Ok(canonical)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExecLeaf {
    Absent,
    VerifiedRegular,
    Invalid,
}

/// The fixed exec-server leaf is checked by itself, not inferred from the code set. A directory,
/// symlink, special file or access error is invalid, never "absent".
fn exec_leaf_state(root: &Path) -> ExecLeaf {
    let path = root.join("bin/codex-exec-server");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ExecLeaf::Absent,
        Err(_) => ExecLeaf::Invalid,
        Ok(meta) if meta.file_type().is_file() => ExecLeaf::VerifiedRegular,
        Ok(_) => ExecLeaf::Invalid,
    }
}

fn scan_package(root: &Path, install: InstallKind, deadline: Instant) -> Result<Scan, Error> {
    let root_meta = fs::symlink_metadata(root).map_err(|_| Error::Unsafe)?;
    check_dir(root, &root_meta)?;
    let (metadata, metadata_id) = read_metadata(root, deadline)?;
    let mut builder = ScanBuilder {
        deadline,
        root_dev: root_meta.dev(),
        entries: 0,
        dirs: Vec::new(),
        files: Vec::new(),
        code: Vec::new(),
        voice: 0,
        voice_ids: HashSet::new(),
    };
    for top in ["bin", "codex-path", "codex-resources"] {
        let dir = root.join(top);
        match fs::symlink_metadata(&dir) {
            Ok(meta) => {
                if !meta.is_dir() {
                    return Err(Error::Unsafe);
                }
                builder.walk(&dir, top, 1)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if top != "bin" {
                    return Err(Error::Unsafe);
                }
            }
            Err(_) => return Err(Error::Unsafe),
        }
    }
    let exec_leaf = exec_leaf_state(root);
    let exec_verified = builder.code.iter().any(|(relative, _)| relative == "bin/codex-exec-server");
    match (install, metadata.exec_server, exec_leaf) {
        (InstallKind::Native, ExecServer::Exact, ExecLeaf::VerifiedRegular) if exec_verified => {}
        (InstallKind::NpmNative, ExecServer::Absent, ExecLeaf::Absent) => {}
        (InstallKind::NpmNative, ExecServer::Exact, ExecLeaf::VerifiedRegular) if exec_verified => {}
        _ => return Err(Error::Unsafe),
    }
    for required in ["bin/codex", "bin/codex-code-mode-host", "codex-path/rg"] {
        if !builder.code.iter().any(|(relative, _)| relative == required) {
            return Err(Error::Unsafe);
        }
    }
    if metadata.version < MIN_VERSION {
        return Err(Error::VersionUnsupported);
    }
    if time_left(deadline).is_none() {
        return Err(Error::Unavailable);
    }
    Ok(Scan {
        metadata_version: metadata.version,
        metadata_id,
        dirs: builder.dirs,
        files: builder.files,
        code: builder.code,
        entries: builder.entries,
    })
}

struct ScanBuilder {
    deadline: Instant,
    root_dev: u64,
    entries: usize,
    dirs: Vec<DirSnap>,
    files: Vec<FileSnap>,
    code: Vec<(String, String)>,
    voice: usize,
    voice_ids: HashSet<String>,
}

impl ScanBuilder {
    fn walk(&mut self, dir: &Path, relative: &str, depth: usize) -> Result<(), Error> {
        if depth > MAX_DEPTH || time_left(self.deadline).is_none() {
            return Err(if depth > MAX_DEPTH { Error::Unsafe } else { Error::Unavailable });
        }
        let before = fs::symlink_metadata(dir).map_err(|_| Error::Unsafe)?;
        check_dir(dir, &before)?;
        if before.dev() != self.root_dev {
            return Err(Error::Unsafe);
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(dir).map_err(|_| Error::Unsafe)? {
            entries.push(entry.map_err(|_| Error::Unsafe)?.path());
        }
        entries.sort();
        let mut names = Vec::with_capacity(entries.len());
        for path in &entries {
            let name = path.file_name().and_then(|n| n.to_str()).ok_or(Error::Unsafe)?;
            if name.is_empty() || name == "." || name == ".." || name.contains('/') {
                return Err(Error::Unsafe);
            }
            names.push(name.to_owned());
        }
        for path in entries {
            if time_left(self.deadline).is_none() {
                return Err(Error::Unavailable);
            }
            self.entries += 1;
            if self.entries > MAX_ENTRIES {
                return Err(Error::Unsafe);
            }
            let name = path.file_name().and_then(|n| n.to_str()).ok_or(Error::Unsafe)?;
            let child_relative = format!("{relative}/{name}");
            let meta = fs::symlink_metadata(&path).map_err(|_| Error::Unsafe)?;
            if meta.file_type().is_symlink() {
                return Err(Error::Unsafe);
            }
            if meta.is_dir() {
                self.walk(&path, &child_relative, depth + 1)?;
            } else if meta.file_type().is_file() {
                self.file(&path, &child_relative, &meta)?;
            } else {
                return Err(Error::Unsafe);
            }
        }
        let after = fs::symlink_metadata(dir).map_err(|_| Error::Unsafe)?;
        if identity(&after) != identity(&before) {
            return Err(Error::Unsafe);
        }
        self.dirs.push(DirSnap { relative: relative.to_owned(), id: identity(&before), names });
        Ok(())
    }

    fn file(&mut self, path: &Path, relative: &str, meta: &fs::Metadata) -> Result<(), Error> {
        check_file(meta)?;
        if meta.dev() != self.root_dev {
            return Err(Error::Unsafe);
        }
        if let Some(identifier) = fixed_identifier(relative) {
            self.macho(path, 0x2)?;
            self.code.push((relative.to_owned(), identifier.to_owned()));
            self.files.push(FileSnap { relative: relative.to_owned(), id: identity(meta) });
            return Ok(());
        }
        if voice_basename(relative).is_some() {
            self.voice += 1;
            if self.voice > MAX_VOICE_DYLIBS {
                return Err(Error::Unsafe);
            }
            self.macho(path, 0x6)?;
            let identifier = voice_identifier(relative).ok_or(Error::Unsafe)?;
            if !self.voice_ids.insert(identifier.clone()) {
                return Err(Error::Unsafe);
            }
            self.code.push((relative.to_owned(), identifier));
            self.files.push(FileSnap { relative: relative.to_owned(), id: identity(meta) });
            return Ok(());
        }
        if is_code(path)? {
            return Err(Error::Unsafe);
        }
        self.files.push(FileSnap { relative: relative.to_owned(), id: identity(meta) });
        Ok(())
    }

    fn macho(&self, path: &Path, expected_filetype: u32) -> Result<(), Error> {
        let info = macho_info(path)?;
        if info.filetype != expected_filetype
            || info.arches.is_empty()
            || info.arches.contains(&Arch::Other)
            || !info.arches.contains(&host_arch())
        {
            return Err(Error::Unsafe);
        }
        Ok(())
    }
}

fn is_code(path: &Path) -> Result<bool, Error> {
    let meta = fs::metadata(path).map_err(|_| Error::Unsafe)?;
    if meta.permissions().mode() & 0o111 != 0 || path.extension().is_some_and(|e| e == "dylib") {
        return Ok(true);
    }
    let (mut file, _) = open_checked(path)?;
    let mut magic = [0u8; 4];
    if file.read_exact(&mut magic).is_err() {
        return Ok(false);
    }
    Ok(matches!(
        magic,
        [0xcf, 0xfa, 0xed, 0xfe] | [0xce, 0xfa, 0xed, 0xfe] | [0xca, 0xfe, 0xba, 0xbe] | [0xca, 0xfe, 0xba, 0xbf]
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arch {
    Arm64,
    X86_64,
    Other,
}

impl Arch {
    fn name(self) -> &'static str {
        match self {
            Self::Arm64 => "arm64",
            Self::X86_64 => "x86_64",
            Self::Other => "unsupported",
        }
    }
}

struct MachoInfo {
    filetype: u32,
    arches: Vec<Arch>,
}

fn arch_of(cputype: u32) -> Arch {
    match cputype {
        0x0100_000c => Arch::Arm64,
        0x0100_0007 => Arch::X86_64,
        _ => Arch::Other,
    }
}

/// Thin or universal Mach-O. Every slice must be a host-allowed architecture, all slices must
/// agree on the filetype, and the host architecture must be present.
fn macho_info(path: &Path) -> Result<MachoInfo, Error> {
    let (mut file, _) = open_checked(path)?;
    let size = file.metadata().map_err(|_| Error::Unsafe)?.size();
    let mut header = [0u8; 32];
    file.read_exact(&mut header).map_err(|_| Error::Unsafe)?;
    if matches!(header[..4], [0xcf, 0xfa, 0xed, 0xfe] | [0xce, 0xfa, 0xed, 0xfe]) {
        if header[..4] != [0xcf, 0xfa, 0xed, 0xfe] {
            return Err(Error::Unsafe);
        }
        let cputype = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        let filetype = u32::from_le_bytes([header[12], header[13], header[14], header[15]]);
        return Ok(MachoInfo { filetype, arches: vec![arch_of(cputype)] });
    }
    let is_fat = matches!(header[..4], [0xca, 0xfe, 0xba, 0xbe] | [0xca, 0xfe, 0xba, 0xbf]);
    if !is_fat {
        return Err(Error::Unsafe);
    }
    let fat64 = header[..4] == [0xca, 0xfe, 0xba, 0xbf];
    let count = u32::from_be_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if count == 0 || count > MAX_ARCHES {
        return Err(Error::Unsafe);
    }
    let entry_size = if fat64 { 32 } else { 20 };
    let table = (8 + count.checked_mul(entry_size).ok_or(Error::Unsafe)?) as u64;
    if table > size {
        return Err(Error::Unsafe);
    }
    let mut arches = Vec::with_capacity(count);
    let mut filetype = None;
    for i in 0..count {
        let mut raw = [0u8; 32];
        let at = 8 + i * entry_size;
        file.seek(SeekFrom::Start(at as u64)).map_err(|_| Error::Unsafe)?;
        file.read_exact(&mut raw[..entry_size]).map_err(|_| Error::Unsafe)?;
        let cputype = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
        let offset = if fat64 {
            u64::from_be_bytes([raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15]])
        } else {
            u64::from(u32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]))
        };
        let slice_size = if fat64 {
            u64::from_be_bytes([raw[16], raw[17], raw[18], raw[19], raw[20], raw[21], raw[22], raw[23]])
        } else {
            u64::from(u32::from_be_bytes([raw[12], raw[13], raw[14], raw[15]]))
        };
        if offset.checked_add(slice_size).is_none_or(|end| end > size) || slice_size < 16 {
            return Err(Error::Unsafe);
        }
        let mut slice = [0u8; 16];
        file.read_exact_at(&mut slice, offset).map_err(|_| Error::Unsafe)?;
        if slice[..4] != [0xcf, 0xfa, 0xed, 0xfe] {
            return Err(Error::Unsafe);
        }
        let slice_type = u32::from_le_bytes([slice[12], slice[13], slice[14], slice[15]]);
        if filetype.replace(slice_type).is_some_and(|seen| seen != slice_type) {
            return Err(Error::Unsafe);
        }
        let arch = arch_of(cputype);
        if arches.contains(&arch) {
            return Err(Error::Unsafe);
        }
        arches.push(arch);
    }
    Ok(MachoInfo { filetype: filetype.ok_or(Error::Unsafe)?, arches })
}

/// Opens a regular file with NOFOLLOW, compares the opened FD identity with the path lstat, and
/// returns both. This is the one read path for metadata, Mach-O headers and signatures.
fn open_checked(path: &Path) -> Result<(File, Identity), Error> {
    let before = fs::symlink_metadata(path).map_err(|_| Error::Unsafe)?;
    check_file(&before)?;
    let file = OpenOptions::new().read(true).custom_flags(O_NOFOLLOW).open(path).map_err(|_| Error::Unsafe)?;
    let after = file.metadata().map_err(|_| Error::Unsafe)?;
    check_file(&after)?;
    if identity(&before) != identity(&after) {
        return Err(Error::Unsafe);
    }
    Ok((file, identity(&before)))
}

fn read_metadata(root: &Path, deadline: Instant) -> Result<(Metadata, Identity), Error> {
    if time_left(deadline).is_none() {
        return Err(Error::Unavailable);
    }
    let path = root.join("codex-package.json");
    let before = fs::symlink_metadata(&path).map_err(|_| Error::Unsafe)?;
    check_file(&before)?;
    if before.len() > PACKAGE_JSON_MAX {
        return Err(Error::Unsafe);
    }
    let (mut file, id) = open_checked(&path)?;
    let mut bytes = Vec::new();
    file.by_ref().take(PACKAGE_JSON_MAX + 1).read_to_end(&mut bytes).map_err(|_| Error::Unsafe)?;
    if bytes.len() as u64 > PACKAGE_JSON_MAX {
        return Err(Error::Unsafe);
    }
    let after = file.metadata().map_err(|_| Error::Unsafe)?;
    if identity(&after) != id || after.len() != before.len() {
        return Err(Error::Unsafe);
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| Error::Unsafe)?;
    let json = JsonParser::parse(text).map_err(|e| match e {
        JsonError::Unsafe => Error::Unsafe,
        JsonError::Syntax => Error::VersionUnsupported,
    })?;
    let metadata = parse_metadata(&json)?;
    Ok((metadata, id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExecServer {
    Absent,
    Exact,
}

struct Metadata {
    version: Version,
    exec_server: ExecServer,
}

fn parse_metadata(json: &Json) -> Result<Metadata, Error> {
    let Json::Obj(fields) = json else {
        return Err(Error::VersionUnsupported);
    };
    let allowed =
        ["layoutVersion", "version", "target", "variant", "entrypoint", "execServer", "resourcesDir", "pathDir"];
    let mut seen = HashSet::new();
    let mut layout = None;
    let mut version = None;
    let mut target = None;
    let mut variant = None;
    let mut entrypoint = None;
    let mut exec_server = ExecServer::Absent;
    let mut resources = None;
    let mut path_dir = None;
    for (key, value) in fields {
        if !allowed.contains(&key.as_str()) || !seen.insert(key.as_str()) {
            return Err(Error::VersionUnsupported);
        }
        match key.as_str() {
            "layoutVersion" => match value {
                Json::Num(1) => layout = Some(()),
                _ => return Err(Error::VersionUnsupported),
            },
            "version" => match value {
                Json::Str(text) => {
                    version = Some(Version::parse(&format!("codex-cli {text}")).ok_or(Error::VersionUnsupported)?)
                }
                _ => return Err(Error::VersionUnsupported),
            },
            "target" => target = Some(json_str(value)?),
            "variant" => variant = Some(json_str(value)?),
            "entrypoint" => entrypoint = Some(json_str(value)?),
            "execServer" => {
                exec_server = match value {
                    Json::Str(text) if text == "bin/codex-exec-server" => ExecServer::Exact,
                    _ => return Err(Error::Unsafe),
                }
            }
            "resourcesDir" => resources = Some(json_str(value)?),
            "pathDir" => path_dir = Some(json_str(value)?),
            _ => return Err(Error::VersionUnsupported),
        }
    }
    if layout.is_none()
        || target != Some(host_target())
        || variant != Some("codex")
        || entrypoint != Some("bin/codex")
        || resources != Some("codex-resources")
        || path_dir != Some("codex-path")
    {
        return Err(Error::VersionUnsupported);
    }
    Ok(Metadata { version: version.ok_or(Error::VersionUnsupported)?, exec_server })
}

fn json_str(value: &Json) -> Result<&str, Error> {
    match value {
        Json::Str(text) => Ok(text),
        _ => Err(Error::VersionUnsupported),
    }
}

#[derive(Debug)]
enum Json {
    Null,
    Bool,
    Num(u64),
    Str(String),
    Arr,
    Obj(Vec<(String, Json)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsonError {
    Syntax,
    Unsafe,
}

/// Strict JSON reader: at most 4 levels, duplicate keys are unsafe, and only canonical u64
/// numbers are accepted. Syntax errors are `VersionUnsupported`; depth/duplicates are `Unsafe`.
struct JsonParser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> JsonParser<'a> {
    fn parse(text: &'a str) -> Result<Json, JsonError> {
        let mut parser = Self { bytes: text.as_bytes(), at: 0 };
        parser.ws();
        let value = parser.value(1)?;
        parser.ws();
        if parser.at != parser.bytes.len() {
            return Err(JsonError::Syntax);
        }
        Ok(value)
    }

    fn ws(&mut self) {
        while self.bytes.get(self.at).is_some_and(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t')) {
            self.at += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn value(&mut self, depth: usize) -> Result<Json, JsonError> {
        if depth > 4 {
            return Err(JsonError::Unsafe);
        }
        self.ws();
        match self.peek().ok_or(JsonError::Syntax)? {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string().map(Json::Str),
            b't' => {
                self.literal(b"true")?;
                Ok(Json::Bool)
            }
            b'f' => {
                self.literal(b"false")?;
                Ok(Json::Bool)
            }
            b'n' => {
                self.literal(b"null")?;
                Ok(Json::Null)
            }
            b'0'..=b'9' => self.number(),
            _ => Err(JsonError::Syntax),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, JsonError> {
        self.at += 1;
        let mut fields = Vec::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Ok(Json::Obj(fields));
        }
        loop {
            self.ws();
            let key = self.string()?;
            if fields.iter().any(|(seen, _)| seen == &key) {
                return Err(JsonError::Unsafe);
            }
            self.ws();
            if self.peek() != Some(b':') {
                return Err(JsonError::Syntax);
            }
            self.at += 1;
            let value = self.value(depth + 1)?;
            fields.push((key, value));
            self.ws();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(Json::Obj(fields));
                }
                _ => return Err(JsonError::Syntax),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, JsonError> {
        self.at += 1;
        self.ws();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Ok(Json::Arr);
        }
        loop {
            self.value(depth + 1)?;
            self.ws();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(Json::Arr);
                }
                _ => return Err(JsonError::Syntax),
            }
        }
    }

    fn number(&mut self) -> Result<Json, JsonError> {
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        if self.peek().is_some_and(|b| matches!(b, b'.' | b'e' | b'E' | b'-' | b'+')) {
            return Err(JsonError::Syntax);
        }
        let text = std::str::from_utf8(&self.bytes[start..self.at]).map_err(|_| JsonError::Syntax)?;
        if text.len() > 1 && text.starts_with('0') {
            return Err(JsonError::Syntax);
        }
        text.parse::<u64>().map(Json::Num).map_err(|_| JsonError::Syntax)
    }

    fn literal(&mut self, word: &[u8]) -> Result<(), JsonError> {
        if self.bytes.get(self.at..self.at + word.len()) == Some(word) {
            self.at += word.len();
            Ok(())
        } else {
            Err(JsonError::Syntax)
        }
    }

    fn string(&mut self) -> Result<String, JsonError> {
        if self.peek() != Some(b'"') {
            return Err(JsonError::Syntax);
        }
        self.at += 1;
        let mut out = String::new();
        loop {
            let byte = self.peek().ok_or(JsonError::Syntax)?;
            self.at += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escape = self.peek().ok_or(JsonError::Syntax)?;
                    self.at += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let mut code = self.hex4()?;
                            if (0xd800..=0xdbff).contains(&code) {
                                if self.peek() != Some(b'\\') {
                                    return Err(JsonError::Syntax);
                                }
                                self.at += 1;
                                if self.peek() != Some(b'u') {
                                    return Err(JsonError::Syntax);
                                }
                                self.at += 1;
                                let low = self.hex4()?;
                                if !(0xdc00..=0xdfff).contains(&low) {
                                    return Err(JsonError::Syntax);
                                }
                                code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                            } else if (0xdc00..=0xdfff).contains(&code) {
                                return Err(JsonError::Syntax);
                            }
                            out.push(char::from_u32(code).ok_or(JsonError::Syntax)?);
                        }
                        _ => return Err(JsonError::Syntax),
                    }
                }
                0x00..=0x1f => return Err(JsonError::Syntax),
                _ => {
                    let start = self.at - 1;
                    while self.peek().is_some_and(|b| b >= 0x80) {
                        self.at += 1;
                    }
                    out.push_str(std::str::from_utf8(&self.bytes[start..self.at]).map_err(|_| JsonError::Syntax)?);
                }
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, JsonError> {
        let mut value = 0u32;
        for _ in 0..4 {
            let byte = self.peek().ok_or(JsonError::Syntax)?;
            self.at += 1;
            let digit = match byte {
                b'0'..=b'9' => (byte - b'0') as u32,
                b'a'..=b'f' => (byte - b'a' + 10) as u32,
                b'A'..=b'F' => (byte - b'A' + 10) as u32,
                _ => return Err(JsonError::Syntax),
            };
            value = value * 16 + digit;
        }
        Ok(value)
    }
}

/// The production codesign runner. Fixed argv, fixed env, bounded drain and process-group cleanup.
trait CodesignRunner {
    fn run(&self, args: &[&str], deadline: Instant) -> Result<CommandOutput, Error>;
}

struct RealCodesign;

impl CodesignRunner for RealCodesign {
    fn run(&self, args: &[&str], deadline: Instant) -> Result<CommandOutput, Error> {
        run_codesign(args, deadline)
    }
}

impl<T: CodesignRunner> CodesignRunner for std::rc::Rc<T> {
    fn run(&self, args: &[&str], deadline: Instant) -> Result<CommandOutput, Error> {
        (**self).run(args, deadline)
    }
}

pub struct SystemSigner {
    deadline: Cell<Option<Instant>>,
    used: Cell<usize>,
    runner: Box<dyn CodesignRunner>,
}

impl Default for SystemSigner {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemSigner {
    pub fn new() -> Self {
        Self { deadline: Cell::new(None), used: Cell::new(0), runner: Box::new(RealCodesign) }
    }

    #[cfg(test)]
    fn with_runner(runner: Box<dyn CodesignRunner>) -> Self {
        Self { deadline: Cell::new(None), used: Cell::new(0), runner }
    }
}

impl Signer for SystemSigner {
    fn begin(&self, deadline: Instant) {
        self.deadline.set(Some(deadline));
        self.used.set(0);
    }

    fn verify(&self, path: &Path, identifier: &str) -> Result<(), Error> {
        if identifier.is_empty()
            || identifier.len() > 256
            || !identifier.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        {
            return Err(Error::Unsafe);
        }
        let info = macho_info(path)?;
        if !matches!(info.filetype, 0x2 | 0x6) {
            return Err(Error::Unsafe);
        }
        let path = path.to_str().ok_or(Error::Unsafe)?;
        let req = format!(
            "=anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"{TEAM}\" and identifier \"{identifier}\""
        );
        let deadline = self.deadline.get().unwrap_or_else(|| Instant::now() + PACKAGE_TIMEOUT);
        let call = std::cmp::min(deadline, Instant::now() + CODESIGN_TIMEOUT);
        if time_left(call).is_none() {
            return Err(Error::Unavailable);
        }
        let verify = self
            .runner
            .run(&["--verify", "--strict", "--all-architectures", "--test-requirement", &req, path], call)?;
        if !verify.status.success() {
            return Err(Error::Unsafe);
        }
        self.account(verify.bytes)?;
        for arch in &info.arches {
            let call = std::cmp::min(deadline, Instant::now() + CODESIGN_TIMEOUT);
            if time_left(call).is_none() {
                return Err(Error::Unavailable);
            }
            let display = self.runner.run(&["--display", "--verbose=4", "--architecture", arch.name(), path], call)?;
            if !display.status.success() {
                return Err(Error::Unsafe);
            }
            parse_display(&display.stderr, identifier)?;
            self.account(display.bytes)?;
        }
        Ok(())
    }
}

impl SystemSigner {
    fn account(&self, bytes: usize) -> Result<(), Error> {
        let sum = self.used.get().saturating_add(bytes);
        if sum > PACKAGE_MAX_OUTPUT {
            return Err(Error::Unavailable);
        }
        self.used.set(sum);
        Ok(())
    }
}

/// Exactly one `flags=0x…` token; the hex must end at end-of-line, whitespace, or one balanced
/// parenthesized suffix such as `(runtime)`. Anything else is ambiguous and unsafe.
fn parse_flags(line: &str) -> Result<u64, Error> {
    if line.match_indices("flags=").count() != 1 {
        return Err(Error::Unsafe);
    }
    let (_, tail) = line.split_once("flags=").ok_or(Error::Unsafe)?;
    let tail = tail.strip_prefix("0x").or_else(|| tail.strip_prefix("0X")).ok_or(Error::Unsafe)?;
    let end = tail.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(tail.len());
    if end == 0 {
        return Err(Error::Unsafe);
    }
    let value = u64::from_str_radix(&tail[..end], 16).map_err(|_| Error::Unsafe)?;
    let rest = &tail[end..];
    if rest.is_empty() {
        return Ok(value);
    }
    let rest = rest.strip_prefix('(').ok_or(Error::Unsafe)?;
    let close = rest.find(')').ok_or(Error::Unsafe)?;
    let suffix = &rest[..close];
    let after = &rest[close + 1..];
    if suffix.is_empty()
        || !suffix.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b',' | b'_' | b'+' | b'-' | b' '))
        || !(after.is_empty() || after.starts_with(' ') || after.starts_with('\t'))
    {
        return Err(Error::Unsafe);
    }
    Ok(value)
}

fn parse_display(bytes: &[u8], identifier: &str) -> Result<(), Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Unsafe)?;
    let mut seen_identifier = false;
    let mut seen_team = false;
    let mut code_directories = 0usize;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("Identifier=") {
            if seen_identifier || value != identifier {
                return Err(Error::Unsafe);
            }
            seen_identifier = true;
        } else if let Some(value) = line.strip_prefix("TeamIdentifier=") {
            if seen_team || value != TEAM {
                return Err(Error::Unsafe);
            }
            seen_team = true;
        } else if line.starts_with("CodeDirectory") {
            let flags = parse_flags(line)?;
            if flags & 0x10000 == 0 {
                return Err(Error::Unsafe);
            }
            code_directories += 1;
        } else if line.contains("flags=") {
            return Err(Error::Unsafe);
        }
    }
    if !seen_identifier || !seen_team || code_directories != 1 {
        return Err(Error::Unsafe);
    }
    Ok(())
}

#[derive(Debug)]
struct CommandOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    bytes: usize,
}

fn run_codesign(args: &[&str], deadline: Instant) -> Result<CommandOutput, Error> {
    let call_end = std::cmp::min(deadline, Instant::now() + CODESIGN_TIMEOUT);
    if time_left(call_end).is_none() {
        return Err(Error::Unavailable);
    }
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().map_err(|_| Error::Unavailable)?;
    if time_left(call_end).is_none() {
        return Err(Error::Unavailable);
    }
    let mut command = Command::new(CODESIGN);
    command.args(args);
    run_bounded(command, call_end, CODESIGN_MAX_BYTES, &[])
}

fn step_env(step: Step, home: Option<OsString>, codex_home: Option<OsString>) -> Vec<(OsString, OsString)> {
    let mut env = Vec::new();
    if let Some(home) = home {
        env.push((OsString::from("HOME"), home));
    }
    if step == Step::Status {
        if let Some(codex_home) = codex_home {
            env.push((OsString::from("CODEX_HOME"), codex_home));
        }
    }
    env
}

fn scratch_dir() -> Result<PathBuf, Error> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("{SCRATCH_PREFIX}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).ok()?;
        let mut mode = fs::metadata(&dir).ok()?.permissions();
        mode.set_mode(0o700);
        fs::set_permissions(&dir, mode).ok()?;
        Some(dir)
    })
    .clone()
    .ok_or(Error::Unavailable)
}

/// Serializes bounded commands and owns any pipe reader that could not be joined. If a descendant
/// leaves our process group and keeps a pipe open, its reader stays here and new work is refused
/// until it finishes. This bounds detached threads and FDs to one command; no other group is killed.
static COMMAND_GATE: Mutex<CommandGate> = Mutex::new(CommandGate { detached: Vec::new() });

struct CommandGate {
    detached: Vec<std::thread::JoinHandle<()>>,
}

impl CommandGate {
    fn reap(&mut self) -> bool {
        if !self.detached.iter().all(|reader| reader.is_finished()) {
            return false;
        }
        for reader in self.detached.drain(..) {
            let _ = reader.join();
        }
        true
    }

    fn defer(&mut self, readers: Vec<std::thread::JoinHandle<()>>) {
        self.detached.extend(readers);
    }
}

/// Stops this command's own process group and joins both pipe readers. The group was created by
/// `process_group(0)` on the child above; no other process group is ever signalled. Readers still
/// blocked on a pipe held by an escaped descendant are returned for the gate to track.
fn cleanup_group(
    child: &mut std::process::Child,
    readers: Vec<std::thread::JoinHandle<()>>,
) -> Vec<std::thread::JoinHandle<()>> {
    kill_group(child.id());
    let _ = child.kill();
    let _ = child.wait();
    let end = Instant::now() + Duration::from_millis(200);
    while !readers.iter().all(|reader| reader.is_finished()) {
        if Instant::now() >= end {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut detached = Vec::new();
    for reader in readers {
        if reader.is_finished() {
            let _ = reader.join();
        } else {
            detached.push(reader);
        }
    }
    detached
}

fn lock_gate_until(deadline: Instant) -> Result<std::sync::MutexGuard<'static, CommandGate>, Error> {
    loop {
        if time_left(deadline).is_none() {
            return Err(Error::Unavailable);
        }
        match COMMAND_GATE.try_lock() {
            Ok(gate) => return Ok(gate),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => return Ok(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                let left = time_left(deadline).ok_or(Error::Unavailable)?;
                std::thread::sleep(left.min(Duration::from_millis(5)));
            }
        }
    }
}

fn spawn_bounded(mut command: Command, deadline: Instant) -> Result<std::process::Child, Error> {
    if time_left(deadline).is_none() {
        return Err(Error::Unavailable);
    }
    command.spawn().map_err(|_| Error::Unavailable)
}

fn run_bounded(
    mut command: Command,
    deadline: Instant,
    cap: usize,
    env: &[(OsString, OsString)],
) -> Result<CommandOutput, Error> {
    if time_left(deadline).is_none() {
        return Err(Error::Unavailable);
    }
    let mut gate = lock_gate_until(deadline)?;
    if time_left(deadline).is_none() {
        return Err(Error::Unavailable);
    }
    if !gate.reap() {
        return Err(Error::Unavailable);
    }
    if time_left(deadline).is_none() {
        return Err(Error::Unavailable);
    }
    let cwd = scratch_dir()?;
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C")
        .env("LC_ALL", "C")
        .envs(env.iter().map(|(key, value)| (key, value)))
        .current_dir(cwd)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn_bounded(command, deadline)?;
    let stdout = child.stdout.take().ok_or(Error::Unavailable)?;
    let stderr = child.stderr.take().ok_or(Error::Unavailable)?;
    let (tx, rx) = mpsc::channel();
    let tx_out = tx.clone();
    let reader_out = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut limited = stdout.take(cap as u64 + 1);
        let ok = limited.read_to_end(&mut buf).is_ok();
        let _ = tx_out.send((0usize, buf, ok));
    });
    let reader_err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut limited = stderr.take(cap as u64 + 1);
        let ok = limited.read_to_end(&mut buf).is_ok();
        let _ = tx.send((1usize, buf, ok));
    });
    let readers = vec![reader_out, reader_err];
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if time_left(deadline).is_none() {
                    let leftover = cleanup_group(&mut child, readers);
                    gate.defer(leftover);
                    return Err(Error::Unavailable);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let leftover = cleanup_group(&mut child, readers);
                gate.defer(leftover);
                return Err(Error::Unavailable);
            }
        }
    };
    // Even a normal parent can leave helpers holding the pipes. Our own group is stopped before
    // waiting for EOF; a reader still blocked by an escaped descendant is kept for the next gate.
    let leftover = cleanup_group(&mut child, readers);
    if !leftover.is_empty() {
        gate.defer(leftover);
        return Err(Error::Unavailable);
    }
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut truncated = false;
    for _ in 0..2 {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok((0, bytes, ok)) => {
                truncated |= !ok;
                stdout = bytes;
            }
            Ok((1, bytes, ok)) => {
                truncated |= !ok;
                stderr = bytes;
            }
            _ => return Err(Error::Unavailable),
        }
    }
    let bytes = stdout.len() + stderr.len();
    if truncated || bytes > cap {
        return Err(Error::Unavailable);
    }
    Ok(CommandOutput { status, stdout, stderr, bytes })
}

#[cfg(test)]
fn detached_reader_count() -> usize {
    COMMAND_GATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).detached.len()
}

fn kill_group(pid: u32) {
    let _ = Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The two fixed CLI invocations. There is deliberately no login step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Version,
    Status,
}

impl Step {
    pub fn argv(self) -> &'static [&'static str] {
        match self {
            Self::Version => &["--version"],
            Self::Status => &["login", "status"],
        }
    }

    fn cap(self) -> usize {
        match self {
            Self::Version => VERSION_MAX_BYTES,
            Self::Status => STATUS_MAX_BYTES,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunOutput {
    pub argv: Vec<String>,
    pub exit: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub trait CliTransport {
    fn run(&self, step: Step, deadline: Instant) -> Result<RunOutput, Error>;
}

/// The shared status-only coordinator. It checks the exact package version, then `login status`.
/// It has no code path that can start `login`.
pub fn run_status_check(
    transport: &dyn CliTransport,
    package_version: Version,
    budget: Duration,
) -> Result<Status, Error> {
    let end = Instant::now() + budget;
    let version_deadline =
        time_left(end).map(|left| Instant::now() + left.min(VERSION_TIMEOUT)).ok_or(Error::Unavailable)?;
    let version = transport.run(Step::Version, version_deadline)?;
    if version.exit != Some(0) || version.stdout.len() > VERSION_MAX_BYTES || !version.stderr.is_empty() {
        return Err(Error::Unavailable);
    }
    let text = std::str::from_utf8(&version.stdout).map_err(|_| Error::Unavailable)?;
    let actual = Version::parse(text).ok_or(Error::VersionUnsupported)?;
    if actual != package_version || actual < MIN_VERSION {
        return Err(Error::VersionUnsupported);
    }
    let status_deadline =
        time_left(end).map(|left| Instant::now() + left.min(STATUS_TIMEOUT)).ok_or(Error::Unavailable)?;
    let status = transport.run(Step::Status, status_deadline)?;
    if time_left(end).is_none() {
        return Err(Error::Unavailable);
    }
    if status.stdout.len() > STATUS_MAX_BYTES || status.stderr.len() > STATUS_MAX_BYTES {
        return Err(Error::Unavailable);
    }
    let stdout = std::str::from_utf8(&status.stdout).map_err(|_| Error::Unavailable)?;
    let stderr = std::str::from_utf8(&status.stderr).map_err(|_| Error::Unavailable)?;
    parse_status(status.exit, stdout, stderr)
}

/// The real installed CLI transport (C1 is fake-only; the production lock keeps it unreachable).
pub struct SystemTransport {
    package: Package,
    signer: SystemSigner,
}

impl SystemTransport {
    pub fn new(package: Package) -> Self {
        Self { package, signer: SystemSigner::new() }
    }

    pub fn package_version(&self) -> Version {
        self.package.version
    }
}

impl CliTransport for SystemTransport {
    fn run(&self, step: Step, deadline: Instant) -> Result<RunOutput, Error> {
        self.package.revalidate_until(&self.signer, deadline)?;
        let mut command = Command::new(&self.package.entry);
        command.args(step.argv());
        let env = step_env(step, std::env::var_os("HOME"), std::env::var_os("CODEX_HOME"));
        let out = run_bounded(command, deadline, step.cap(), &env)?;
        self.package.revalidate_until(&self.signer, deadline)?;
        Ok(RunOutput {
            argv: step.argv().iter().map(|arg| (*arg).to_owned()).collect(),
            exit: out.status.code(),
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }
}

#[cfg(test)]
#[path = "codex_cli_tests.rs"]
mod tests;

/// Fixed discovery (§1.3): Homebrew/native entry first, then the exact npm JS wrapper and its two
/// fixed native candidates. The JS file is never read or executed.
pub fn detect_default(signer: &dyn Signer) -> Result<Package, Error> {
    detect(&[PathBuf::from("/opt/homebrew"), PathBuf::from("/usr/local")], signer)
}

pub fn detect(prefixes: &[PathBuf], signer: &dyn Signer) -> Result<Package, Error> {
    for prefix in prefixes {
        let entry = prefix.join("bin/codex");
        let entry_meta = match fs::symlink_metadata(&entry) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(Error::Unsafe),
        };
        if entry_meta.is_dir() {
            return Err(Error::Unsafe);
        }
        let prefix_canonical = fs::canonicalize(prefix).map_err(|_| Error::Unsafe)?;
        let chain = resolve_entry(&entry)?;
        if !chain.final_path.starts_with(&prefix_canonical) {
            return Err(Error::Unsafe);
        }
        let npm_js = prefix_canonical.join("lib/node_modules/@openai/codex/bin/codex.js");
        if chain.final_path == npm_js {
            return detect_npm(&prefix_canonical, &entry, &npm_js, signer);
        }
        let root = package_root(&chain.final_path)?;
        return check_package(&root, InstallKind::Native, &entry, signer);
    }
    Err(Error::NotFound)
}

fn check_no_symlink_below(prefix: &Path, path: &Path) -> Result<(), Error> {
    let relative = path.strip_prefix(prefix).map_err(|_| Error::Unsafe)?;
    let mut current = prefix.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(Error::Unsafe);
        };
        current.push(name);
        let meta = fs::symlink_metadata(&current).map_err(|_| Error::Unsafe)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(Error::Unsafe);
        }
    }
    Ok(())
}

fn detect_npm(prefix_canonical: &Path, entry: &Path, npm_js: &Path, signer: &dyn Signer) -> Result<Package, Error> {
    let wrapper = prefix_canonical.join("lib/node_modules/@openai/codex");
    let js = fs::symlink_metadata(npm_js).map_err(|_| Error::Unsafe)?;
    check_file(&js)?;
    for dir in [wrapper.clone(), wrapper.join("bin")] {
        let meta = fs::symlink_metadata(&dir).map_err(|_| Error::Unsafe)?;
        check_dir(&dir, &meta)?;
        check_no_symlink_below(prefix_canonical, &dir)?;
    }
    let wrapper_ancestors =
        collect_ancestors(&[wrapper.clone(), wrapper.join("bin")], Instant::now() + PACKAGE_TIMEOUT)?;
    if wrapper_ancestors.is_empty() {
        return Err(Error::Unsafe);
    }
    let platform = if cfg!(target_arch = "aarch64") { "codex-darwin-arm64" } else { "codex-darwin-x64" };
    let target = host_target();
    let candidates = [
        wrapper.join("node_modules/@openai").join(platform).join("vendor").join(target).join("bin/codex"),
        prefix_canonical.join("lib/node_modules/@openai").join(platform).join("vendor").join(target).join("bin/codex"),
    ];
    for candidate in candidates {
        match fs::symlink_metadata(&candidate) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(Error::Unsafe);
                }
                let parent = candidate.parent().ok_or(Error::Unsafe)?;
                check_no_symlink_below(prefix_canonical, parent)?;
                let chain = resolve_entry(&candidate)?;
                if chain.final_path != candidate || !chain.final_path.starts_with(prefix_canonical) {
                    return Err(Error::Unsafe);
                }
                let root = package_root(&chain.final_path)?;
                return check_package(&root, InstallKind::NpmNative, entry, signer);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(Error::Unsafe),
        }
    }
    Err(Error::NotFound)
}
