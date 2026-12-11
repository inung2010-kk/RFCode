//! G4-B selected-folder policy (ARCH g4b §2·§3). The engine is the final authority: it keeps an
//! open handle for its startup folder and revalidates before every preview. The app may call the
//! same functions for its chooser and for the workspace snapshot it sends to the engine.
//!
//! The API only describes and previews paths. It never writes, executes, reads a project file or
//! provides a writable handle. The single content read is `.git/HEAD` through [`WorkspaceRoot::branch`].

#![forbid(unsafe_code)]

use rustix::fs::{
    fstat, fstatfs, getpath, openat, statat, AtFlags, FileType, Mode, OFlags, Stat, CWD,
};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::OwnedFd;
use std::path::{Component, Path, PathBuf};

/// UTF-8 bytes allowed for a selection or a preview path.
pub const MAX_PATH_BYTES: usize = 4096;
/// Components allowed in a preview path.
pub const MAX_COMPONENTS: usize = 64;
/// `.git/HEAD` bytes allowed, including the optional LF/CRLF.
pub const MAX_HEAD_BYTES: u64 = 4096;
/// Branch bytes allowed in a valid HEAD ref.
pub const MAX_BRANCH_BYTES: usize = 256;

/// `(dev, ino, birthSec, birthNsec)` as the wire and the conversation store use it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Non-negative decimal string.
    pub dev: String,
    /// Non-negative decimal string.
    pub ino: String,
    /// Non-negative decimal string (seconds since the Unix epoch).
    pub birth_sec: String,
    /// 0..=999_999_999.
    pub birth_nsec: u32,
}

impl Identity {
    fn dev_u64(&self) -> Option<u64> {
        self.dev.parse().ok()
    }
}

/// A canonical folder that passed [`validate_selection`]. Only this function can create one.
#[derive(Debug)]
pub struct SelectedRoot {
    path: PathBuf,
    identity: Identity,
    dev: u64,
}

impl SelectedRoot {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }
}

/// The engine's startup directory handle: canonical path, identity and an open FD.
pub struct StartupRoot {
    fd: OwnedFd,
    path: PathBuf,
    identity: Identity,
    dev: u64,
}

impl StartupRoot {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The startup FD still names the same directory at the same path.
    pub fn revalidate(&self) -> Result<(), PathError> {
        revalidate_fd(&self.fd, &self.path, &self.identity, self.dev)
    }
}

/// A bound workspace root. It owns the only open root handle used by previews and HEAD reads.
pub struct WorkspaceRoot {
    fd: OwnedFd,
    path: PathBuf,
    identity: Identity,
    dev: u64,
}

impl WorkspaceRoot {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The root FD still names the same directory at the same path on a local filesystem.
    pub fn revalidate(&self) -> Result<(), PathError> {
        revalidate_fd(&self.fd, &self.path, &self.identity, self.dev)
    }

    /// A non-executing preview of a root-relative path. No file bytes are read and no handle is
    /// returned. A missing leaf is allowed when every parent exists and was verified.
    pub fn preview(&self, relative: &str) -> Result<PathPreview, PathError> {
        let parts = relative_parts(relative)?;
        self.revalidate()?;
        let mut current = self.fd.try_clone().map_err(|_| PathError::Unavailable)?;
        for (index, part) in parts.iter().enumerate() {
            let leaf = index + 1 == parts.len();
            let stat = match statat(&current, *part, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => stat,
                Err(Errno::NOENT) if leaf => return self.missing_leaf(relative, &current, part),
                Err(Errno::NOENT) => return Err(PathError::Missing),
                Err(_) => return Err(PathError::Unavailable),
            };
            let kind = FileType::from_raw_mode(stat.st_mode);
            if matches!(kind, FileType::Symlink) {
                return Err(PathError::Symlink);
            }
            if dev_of(&stat)? != self.dev {
                return Err(PathError::Outside);
            }
            if leaf {
                if !matches!(kind, FileType::RegularFile) {
                    return Err(PathError::Invalid);
                }
                if stat.st_nlink != 1 {
                    return Err(PathError::Hardlink);
                }
                let identity = Identity::from_stat(&stat)?;
                let again = statat(&current, *part, AtFlags::SYMLINK_NOFOLLOW)
                    .map_err(|_| PathError::Race)?;
                if Identity::from_stat(&again)? != identity || again.st_nlink != 1 {
                    return Err(PathError::Race);
                }
                self.revalidate()?;
                return Ok(PathPreview {
                    path: self.path.join(relative),
                    root: self.identity.clone(),
                    exists: true,
                    leaf: Some(identity),
                });
            }
            if !matches!(kind, FileType::Directory) {
                return Err(PathError::Invalid);
            }
            let next = open_dir_at(&current, part)?;
            let next_stat = fstat(&next).map_err(|_| PathError::Unavailable)?;
            if !is_dir(&next_stat) {
                return Err(PathError::Invalid);
            }
            if dev_of(&next_stat)? != self.dev {
                return Err(PathError::Outside);
            }
            if next_stat.st_ino != stat.st_ino {
                return Err(PathError::Race);
            }
            current = next;
        }
        Err(PathError::Invalid)
    }

    /// The branch chip hint: one `.git/HEAD` read, 1..=4096 bytes, regular single-link file on the
    /// same device. Any anomaly returns `None` (the folder remains usable; the chip is hidden).
    pub fn branch(&self) -> Result<Option<String>, PathError> {
        self.revalidate()?;
        let git_stat = match statat(&self.fd, ".git", AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(_) => return Ok(None),
        };
        if !is_dir(&git_stat) || dev_of(&git_stat).ok() != Some(self.dev) {
            return Ok(None);
        }
        let git = match openat(&self.fd, ".git", dir_flags(), Mode::empty()) {
            Ok(fd) => fd,
            Err(_) => return Ok(None),
        };
        let git_fd_stat = match fstat(&git) {
            Ok(stat) => stat,
            Err(_) => return Ok(None),
        };
        if !is_dir(&git_fd_stat)
            || git_fd_stat.st_ino != git_stat.st_ino
            || dev_of(&git_fd_stat).ok() != Some(self.dev)
        {
            return Ok(None);
        }
        let head_stat = match statat(&git, "HEAD", AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(_) => return Ok(None),
        };
        if !matches!(
            FileType::from_raw_mode(head_stat.st_mode),
            FileType::RegularFile
        ) || head_stat.st_nlink != 1
            || head_stat.st_size < 1
            || head_stat.st_size as u64 > MAX_HEAD_BYTES
            || dev_of(&head_stat).ok() != Some(self.dev)
        {
            return Ok(None);
        }
        let Some(head_identity) = Identity::from_stat(&head_stat).ok() else {
            return Ok(None);
        };
        let head = match openat(&git, "HEAD", head_flags(), Mode::empty()) {
            Ok(fd) => fd,
            Err(_) => return Ok(None),
        };
        let fd_stat = match fstat(&head) {
            Ok(stat) => stat,
            Err(_) => return Ok(None),
        };
        if Identity::from_stat(&fd_stat).ok().as_ref() != Some(&head_identity)
            || fd_stat.st_nlink != 1
            || fd_stat.st_size < 1
            || fd_stat.st_size as u64 > MAX_HEAD_BYTES
        {
            return Ok(None);
        }
        let mut bytes = Vec::with_capacity((MAX_HEAD_BYTES + 1) as usize);
        if std::fs::File::from(head)
            .take(MAX_HEAD_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.is_empty()
            || bytes.len() as u64 > MAX_HEAD_BYTES
        {
            return Ok(None);
        }
        self.revalidate()?;
        // The `.git` directory and the HEAD path must still name the objects that were read.
        let git_after = match statat(&self.fd, ".git", AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(_) => return Ok(None),
        };
        if git_after.st_ino != git_fd_stat.st_ino || dev_of(&git_after).ok() != Some(self.dev) {
            return Ok(None);
        }
        let head_after = match statat(&git, "HEAD", AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(_) => return Ok(None),
        };
        if Identity::from_stat(&head_after).ok().as_ref() != Some(&head_identity) {
            return Ok(None);
        }
        Ok(parse_head(&bytes))
    }

    fn missing_leaf(
        &self,
        relative: &str,
        parent: &OwnedFd,
        part: &str,
    ) -> Result<PathPreview, PathError> {
        match statat(parent, part, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => {}
            Ok(_) => return Err(PathError::Race),
            Err(_) => return Err(PathError::Unavailable),
        }
        self.revalidate()?;
        match statat(parent, part, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => Ok(PathPreview {
                path: self.path.join(relative),
                root: self.identity.clone(),
                exists: false,
                leaf: None,
            }),
            Ok(_) => Err(PathError::Race),
            Err(_) => Err(PathError::Unavailable),
        }
    }
}

/// A non-executing preview: display path, root identity, existence and the existing leaf identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathPreview {
    path: PathBuf,
    root: Identity,
    exists: bool,
    leaf: Option<Identity>,
}

impl PathPreview {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn root_identity(&self) -> &Identity {
        &self.root
    }

    pub fn exists(&self) -> bool {
        self.exists
    }

    pub fn leaf_identity(&self) -> Option<&Identity> {
        self.leaf.as_ref()
    }
}

/// A fixed policy refusal. `Unavailable` is the only one the engine maps to -32603; every other
/// code is -32602 with `error.data.code`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathError {
    Forbidden,
    Missing,
    Changed,
    NotBound,
    Invalid,
    Outside,
    Symlink,
    Hardlink,
    Protected,
    Race,
    Unavailable,
}

impl PathError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Forbidden => "workspace_forbidden",
            Self::Missing => "workspace_missing",
            Self::Changed => "workspace_changed",
            Self::NotBound => "workspace_not_bound",
            Self::Invalid => "path_invalid",
            Self::Outside => "path_outside",
            Self::Symlink => "path_symlink",
            Self::Hardlink => "path_hardlink",
            Self::Protected => "path_protected",
            Self::Race => "path_race",
            Self::Unavailable => "workspace_unavailable",
        }
    }

    pub fn is_unavailable(self) -> bool {
        matches!(self, Self::Unavailable)
    }
}

impl std::fmt::Display for PathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for PathError {}

/// Capture the engine's startup handle. This does not apply the forbidden list (the caller applies
/// [`validate_selection`] to the same path); it does require a local filesystem and a birthtime.
pub fn capture_startup() -> Result<StartupRoot, PathError> {
    let cwd = std::env::current_dir().map_err(|_| PathError::Unavailable)?;
    let path = fs::canonicalize(&cwd).map_err(map_io)?;
    let fd = open_dir(&path)?;
    let identity = identity_of(&fd)?;
    let dev = identity.dev_u64().ok_or(PathError::Unavailable)?;
    if !is_local(&fd)? {
        return Err(PathError::Forbidden);
    }
    if path_of(&fd)? != path {
        return Err(PathError::Race);
    }
    Ok(StartupRoot {
        fd,
        path,
        identity,
        dev,
    })
}

/// Canonicalize and apply the fixed forbidden list and the protected-name rule.
pub fn validate_selection(path: &Path, home: &Path) -> Result<SelectedRoot, PathError> {
    let text = path.as_os_str().to_str().ok_or(PathError::Invalid)?;
    if text.is_empty()
        || text.len() > MAX_PATH_BYTES
        || text.chars().any(|c| c == '\0' || c.is_control())
        || !path.is_absolute()
    {
        return Err(PathError::Invalid);
    }
    let canonical = fs::canonicalize(path).map_err(map_io)?;
    let canonical_text = canonical.to_str().ok_or(PathError::Invalid)?;
    if canonical_text.is_empty() || canonical_text.len() > MAX_PATH_BYTES {
        return Err(PathError::Invalid);
    }
    let meta = fs::metadata(&canonical).map_err(map_io)?;
    if !meta.is_dir() {
        return Err(PathError::Invalid);
    }
    let home = fs::canonicalize(home).map_err(|_| PathError::Unavailable)?;
    if is_forbidden(&canonical, &home) {
        return Err(PathError::Forbidden);
    }
    for component in canonical.components() {
        if let Component::Normal(name) = component {
            let name = name.to_str().ok_or(PathError::Invalid)?;
            if protected_name(name) {
                return Err(PathError::Protected);
            }
        }
    }
    let fd = match open_dir(&canonical) {
        Ok(fd) => fd,
        Err(PathError::Symlink) => return Err(PathError::Race),
        Err(error) => return Err(error),
    };
    let identity = identity_of(&fd)?;
    let dev = identity.dev_u64().ok_or(PathError::Unavailable)?;
    if !is_local(&fd)? {
        return Err(PathError::Forbidden);
    }
    if path_of(&fd)? != canonical {
        return Err(PathError::Race);
    }
    Ok(SelectedRoot {
        path: canonical,
        identity,
        dev,
    })
}

/// Open the selected root again and require the same identity, path and local filesystem.
pub fn bind_startup(selected: &SelectedRoot) -> Result<WorkspaceRoot, PathError> {
    let fd = match open_dir(&selected.path) {
        Ok(fd) => fd,
        Err(PathError::Unavailable) => return Err(PathError::Unavailable),
        Err(_) => return Err(PathError::Changed),
    };
    let identity = identity_of(&fd)?;
    if identity != selected.identity {
        return Err(PathError::Changed);
    }
    if !is_local(&fd)? {
        return Err(PathError::Forbidden);
    }
    if path_of(&fd)? != selected.path {
        return Err(PathError::Changed);
    }
    Ok(WorkspaceRoot {
        fd,
        path: selected.path.clone(),
        identity,
        dev: selected.dev,
    })
}

/// The conservative protected-name matcher shared with the Claude write-scope rule: ASCII ignores
/// case, and any other character may stand for 1 to 3 ASCII letters.
pub fn like_name(name: &str, want: &str) -> bool {
    fn go(n: &[char], w: &[u8]) -> bool {
        match n.split_first() {
            None => w.is_empty(),
            Some((c, rest)) if c.is_ascii() => {
                w.first()
                    .is_some_and(|b| c.to_ascii_lowercase() as u8 == *b)
                    && go(rest, &w[1..])
            }
            Some((_, rest)) => (1..=3.min(w.len()))
                .take_while(|&k| w[..k].iter().all(u8::is_ascii_lowercase))
                .any(|k| go(rest, &w[k..])),
        }
    }
    let n: Vec<char> = name.chars().collect();
    go(&n, want.as_bytes())
}

fn like_prefix(name: &str, want: &str) -> bool {
    fn go(n: &[char], w: &[u8]) -> bool {
        if w.is_empty() {
            return !n.is_empty();
        }
        match n.split_first() {
            None => false,
            Some((c, rest)) if c.is_ascii() => {
                c.to_ascii_lowercase() as u8 == w[0] && go(rest, &w[1..])
            }
            Some((_, rest)) => (1..=3.min(w.len()))
                .take_while(|&k| w[..k].iter().all(u8::is_ascii_lowercase))
                .any(|k| go(rest, &w[k..])),
        }
    }
    let n: Vec<char> = name.chars().collect();
    go(&n, want.as_bytes())
}

const PROTECTED_NAMES: [&str; 10] = [
    ".git",
    ".claude",
    ".mcp.json",
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".config",
    ".env",
];

fn protected_name(name: &str) -> bool {
    PROTECTED_NAMES.iter().any(|want| like_name(name, want)) || like_prefix(name, ".env.")
}

fn relative_parts(relative: &str) -> Result<Vec<&str>, PathError> {
    if relative.starts_with('/') {
        return Err(PathError::Outside);
    }
    if relative.is_empty()
        || relative.len() > MAX_PATH_BYTES
        || relative.ends_with('/')
        || relative.chars().any(|c| c == '\0' || c.is_control())
    {
        return Err(PathError::Invalid);
    }
    let parts: Vec<&str> = relative.split('/').collect();
    if parts.len() > MAX_COMPONENTS {
        return Err(PathError::Invalid);
    }
    if parts.contains(&"..") {
        return Err(PathError::Outside);
    }
    if parts.iter().any(|part| part.is_empty() || *part == ".") {
        return Err(PathError::Invalid);
    }
    for part in &parts {
        if protected_name(part) {
            return Err(PathError::Protected);
        }
    }
    Ok(parts)
}

fn eq_component_ci(got: Component<'_>, want: Component<'_>) -> bool {
    match (got, want) {
        (Component::RootDir, Component::RootDir) => true,
        (Component::Normal(a), Component::Normal(b)) => match (a.to_str(), b.to_str()) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        },
        _ => false,
    }
}

/// Component-wise ASCII case-insensitive prefix. `/tmpfoo` is still not `/tmp`.
fn starts_with_ci(path: &Path, prefix: &Path) -> bool {
    let mut items = path.components();
    for want in prefix.components() {
        let Some(got) = items.next() else {
            return false;
        };
        if !eq_component_ci(got, want) {
            return false;
        }
    }
    true
}

fn same_path_ci(path: &Path, other: &Path) -> bool {
    let mut left = path.components();
    let mut right = other.components();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) if eq_component_ci(a, b) => {}
            _ => return false,
        }
    }
}

/// `home/<name>` below the (case-insensitive) home prefix. Dot-prefixed entries (`.ssh`, `.trash`,
/// …) keep the protected-name alias rule (`like_name`, anchored by the leading `.`). Non-dot
/// entries (`library`) use ASCII case-insensitive equality so normal 3–7 character non-ASCII home
/// folders such as `~/프로젝트` or `~/작업실` are never falsely rejected; on macOS, `canonicalize`
/// already resolves any APFS alias of an existing `~/Library` to `"Library"` before this check.
fn under_home_dir(path: &Path, home: &Path, name: &str) -> bool {
    let mut items = path.components();
    for want in home.components() {
        let Some(got) = items.next() else {
            return false;
        };
        if !eq_component_ci(got, want) {
            return false;
        }
    }
    let Some(Component::Normal(next)) = items.next() else {
        return false;
    };
    next.to_str().is_some_and(|next| {
        if name.starts_with('.') {
            like_name(next, name)
        } else {
            next.eq_ignore_ascii_case(name)
        }
    })
}

fn is_forbidden(path: &Path, home: &Path) -> bool {
    if path == Path::new("/")
        || same_path_ci(path, Path::new("/Users"))
        || same_path_ci(path, Path::new("/Volumes"))
        || same_path_ci(path, home)
    {
        return true;
    }
    // Component-wise prefixes, never a string starts_with: `/tmpfoo` is not `/tmp`.
    const PREFIXES: [&str; 11] = [
        "/System",
        "/Library",
        "/Applications",
        "/usr",
        "/bin",
        "/sbin",
        "/private",
        "/dev",
        "/etc",
        "/var",
        "/tmp",
    ];
    if PREFIXES
        .iter()
        .any(|prefix| starts_with_ci(path, Path::new(prefix)))
    {
        return true;
    }
    // Lowercase on purpose: `like_name` expects a lowercase ASCII pattern. Dot names keep the
    // alias rule in `under_home_dir`; non-dot names use ASCII case-insensitive equality.
    const HOME_DIRS: [&str; 8] = [
        "library", ".ssh", ".gnupg", ".aws", ".azure", ".kube", ".config", ".trash",
    ];
    if HOME_DIRS
        .iter()
        .any(|name| under_home_dir(path, home, name))
    {
        return true;
    }
    if let Ok(temp) = fs::canonicalize(std::env::temp_dir()) {
        if starts_with_ci(path, &temp) {
            return true;
        }
    }
    false
}

fn revalidate_fd(
    fd: &OwnedFd,
    path: &Path,
    identity: &Identity,
    dev: u64,
) -> Result<(), PathError> {
    let stat = fstat(fd).map_err(|_| PathError::Unavailable)?;
    if stat.st_nlink == 0 || !is_dir(&stat) {
        return Err(PathError::Changed);
    }
    if Identity::from_stat(&stat)? != *identity || dev_of(&stat)? != dev {
        return Err(PathError::Changed);
    }
    if !is_local(fd)? {
        return Err(PathError::Forbidden);
    }
    if path_of(fd)? != path {
        return Err(PathError::Changed);
    }
    // The open FD can outlive a removed or renamed directory. Re-open the same path without
    // following links and require the same identity, so a deleted or replaced root is detected.
    let fresh = match open_dir(path) {
        Ok(fresh) => fresh,
        Err(PathError::Unavailable) => return Err(PathError::Unavailable),
        Err(_) => return Err(PathError::Changed),
    };
    if Identity::from_stat(&fstat(&fresh).map_err(|_| PathError::Unavailable)?)? != *identity {
        return Err(PathError::Changed);
    }
    if !is_local(&fresh)? {
        return Err(PathError::Forbidden);
    }
    if path_of(&fresh)? != path {
        return Err(PathError::Changed);
    }
    Ok(())
}

fn identity_of(fd: &OwnedFd) -> Result<Identity, PathError> {
    let stat = fstat(fd).map_err(|_| PathError::Unavailable)?;
    Identity::from_stat(&stat)
}

fn dev_of(stat: &Stat) -> Result<u64, PathError> {
    u64::try_from(stat.st_dev).map_err(|_| PathError::Unavailable)
}

fn is_dir(stat: &Stat) -> bool {
    matches!(FileType::from_raw_mode(stat.st_mode), FileType::Directory)
}

impl Identity {
    fn from_stat(stat: &Stat) -> Result<Self, PathError> {
        #[cfg(target_os = "macos")]
        {
            let birth_sec = stat.st_birthtime;
            let birth_nsec = stat.st_birthtime_nsec;
            if birth_sec < 0 || !(0..1_000_000_000).contains(&birth_nsec) {
                return Err(PathError::Unavailable);
            }
            Ok(Self {
                dev: dev_of(stat)?.to_string(),
                ino: stat.st_ino.to_string(),
                birth_sec: birth_sec.to_string(),
                birth_nsec: u32::try_from(birth_nsec).map_err(|_| PathError::Unavailable)?,
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = stat;
            Err(PathError::Unavailable)
        }
    }
}

// Relative opens always name exactly one component, so O_NOFOLLOW covers the final component.
// The absolute root open needs NOFOLLOW_ANY for every intermediate component. macOS rejects
// O_NOFOLLOW | O_NOFOLLOW_ANY with EINVAL, so the two must not be combined.
fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn root_flags() -> OFlags {
    let mut flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    #[cfg(target_os = "macos")]
    {
        flags |= OFlags::NOFOLLOW_ANY;
    }
    #[cfg(not(target_os = "macos"))]
    {
        flags |= OFlags::NOFOLLOW;
    }
    flags
}

fn head_flags() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC
}

fn open_dir(path: &Path) -> Result<OwnedFd, PathError> {
    openat(CWD, path, root_flags(), Mode::empty()).map_err(map_open)
}

fn open_dir_at(parent: &OwnedFd, name: &str) -> Result<OwnedFd, PathError> {
    openat(parent, name, dir_flags(), Mode::empty()).map_err(map_open)
}

fn map_open(error: Errno) -> PathError {
    match error {
        Errno::NOENT => PathError::Missing,
        Errno::LOOP => PathError::Symlink,
        Errno::NOTDIR => PathError::Invalid,
        _ => PathError::Unavailable,
    }
}

fn map_io(error: std::io::Error) -> PathError {
    if error.kind() == std::io::ErrorKind::NotFound {
        PathError::Missing
    } else {
        PathError::Unavailable
    }
}

fn path_of(fd: &OwnedFd) -> Result<PathBuf, PathError> {
    let path = getpath(fd).map_err(|_| PathError::Changed)?;
    Ok(PathBuf::from(OsStr::from_bytes(path.as_bytes())))
}

#[cfg(target_os = "macos")]
fn is_local(fd: &OwnedFd) -> Result<bool, PathError> {
    const MNT_LOCAL: u32 = 0x0000_1000;
    let fs = fstatfs(fd).map_err(|_| PathError::Unavailable)?;
    Ok(fs.f_flags & MNT_LOCAL != 0)
}

#[cfg(not(target_os = "macos"))]
fn is_local(_fd: &OwnedFd) -> Result<bool, PathError> {
    // The project ships on macOS only; the local-filesystem check is part of that contract.
    Err(PathError::Unavailable)
}

fn parse_head(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = if let Some(text) = text.strip_suffix("\r\n") {
        text
    } else if let Some(text) = text.strip_suffix('\n') {
        text
    } else {
        text
    };
    if text.contains('\n') || text.contains('\r') || text.chars().any(char::is_control) {
        return None;
    }
    let branch = text.strip_prefix("ref: refs/heads/")?;
    if branch.is_empty()
        || branch.len() > MAX_BRANCH_BYTES
        || branch.contains("..")
        || branch.contains("@{")
        || branch.contains('\\')
        || branch.contains(' ')
        || branch
            .chars()
            .any(|c| matches!(c, '~' | '^' | ':' | '?' | '*' | '['))
    {
        return None;
    }
    for part in branch.split('/') {
        if part.is_empty() || part.starts_with('.') || part.ends_with(".lock") {
            return None;
        }
    }
    Some(branch.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_are_the_wire_contract() {
        let cases = [
            (PathError::Forbidden, "workspace_forbidden"),
            (PathError::Missing, "workspace_missing"),
            (PathError::Changed, "workspace_changed"),
            (PathError::NotBound, "workspace_not_bound"),
            (PathError::Invalid, "path_invalid"),
            (PathError::Outside, "path_outside"),
            (PathError::Symlink, "path_symlink"),
            (PathError::Hardlink, "path_hardlink"),
            (PathError::Protected, "path_protected"),
            (PathError::Race, "path_race"),
            (PathError::Unavailable, "workspace_unavailable"),
        ];
        for (error, code) in cases {
            assert_eq!(error.code(), code);
            assert_eq!(error.is_unavailable(), error == PathError::Unavailable);
        }
    }

    #[test]
    fn protected_names_use_the_conservative_alias_rule() {
        for name in [
            ".git",
            ".GIT",
            ".Claude",
            ".mcp.json",
            ".ssh",
            ".env",
            ".env.local",
            ".ENV.PROD",
        ] {
            assert!(protected_name(name), "{name}");
        }
        for name in [
            "git",
            "project",
            "한글 파일",
            "env",
            ".environment",
            ".envx",
        ] {
            assert!(!protected_name(name), "{name}");
        }
        assert!(like_name("ＧＩＴ", "git"));
    }

    #[test]
    fn relative_paths_are_strict() {
        for outside in ["/abs", "/etc/passwd", "..", "../x", "a/../b"] {
            assert_eq!(
                relative_parts(outside).unwrap_err(),
                PathError::Outside,
                "{outside:?}"
            );
        }
        for bad in ["", "a/", "a//b", "a/./b", ".", "a/\0b", "a/\tb"] {
            assert_eq!(
                relative_parts(bad).unwrap_err(),
                PathError::Invalid,
                "{bad:?}"
            );
        }
        for (good, count) in [("a", 1), ("a/b", 2), ("한글 파일/문서.txt", 2)] {
            assert_eq!(relative_parts(good).unwrap().len(), count);
        }
        assert_eq!(
            relative_parts(".git/config").unwrap_err(),
            PathError::Protected
        );
        assert_eq!(
            relative_parts("dir/.env.local").unwrap_err(),
            PathError::Protected
        );
        assert_eq!(
            relative_parts(&"a/".repeat(65)).unwrap_err(),
            PathError::Invalid
        );
    }

    #[test]
    fn home_dir_matcher_keeps_aliases_only_for_dot_names() {
        let home = Path::new("/Users/me");
        for path in [
            "/Users/me/프로젝트",
            "/Users/me/작업실",
            "/Users/me/日本語",
            "/Users/me/가나다라마바사",
        ] {
            assert!(!under_home_dir(Path::new(path), home, "library"), "{path}");
        }
        for path in [
            "/Users/me/Library",
            "/Users/me/library",
            "/Users/me/LIBRARY",
            "/Users/me/library/sub",
        ] {
            assert!(under_home_dir(Path::new(path), home, "library"), "{path}");
        }
        for (path, name) in [
            ("/Users/me/.Trash", ".trash"),
            ("/Users/me/.trash", ".trash"),
            ("/Users/me/.Kube", ".kube"),
            ("/Users/me/.ſsh", ".ssh"),
        ] {
            assert!(under_home_dir(Path::new(path), home, name), "{path}");
        }
    }

    #[test]
    fn head_parser_accepts_one_ref_line_and_rejects_everything_else() {
        let long = vec![b'r'; MAX_BRANCH_BYTES + 1];
        for (bytes, want) in [
            (b"ref: refs/heads/main\n".as_slice(), Some("main")),
            (b"ref: refs/heads/feature/x".as_slice(), Some("feature/x")),
            ("ref: refs/heads/한글\n".as_bytes(), Some("한글")),
            (b"ref: refs/heads/main\r\n".as_slice(), Some("main")),
            (b"ref: refs/heads/main\n\n".as_slice(), None),
            (b"ref: refs/heads/main\r".as_slice(), None),
            (
                b"0123456789abcdef0123456789abcdef01234567\n".as_slice(),
                None,
            ),
            (b"ref: refs/heads/\n".as_slice(), None),
            (b"ref: refs/heads/.hidden\n".as_slice(), None),
            (b"ref: refs/heads/a..b\n".as_slice(), None),
            (b"ref: refs/heads/a@{1}\n".as_slice(), None),
            (b"ref: refs/heads/a b\n".as_slice(), None),
            (b"ref: refs/heads/a.lock\n".as_slice(), None),
            (b"ref: refs/heads//x\n".as_slice(), None),
            (long.as_slice(), None),
            (b"ref: refs/heads/main\0\n".as_slice(), None),
        ] {
            assert_eq!(parse_head(bytes).as_deref(), want, "{bytes:?}");
        }
    }
}
