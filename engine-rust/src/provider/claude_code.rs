//! Claude Code provider (ADR-0002): drives the user's own installed `claude`. Nothing is bundled.

#[cfg(unix)]
pub mod bridge;
#[cfg(unix)]
pub mod child;
pub mod detect;
#[cfg(unix)]
pub mod process;
#[cfg(unix)]
pub mod session;
pub mod stream;
pub mod work;
#[cfg(unix)]
pub mod write_scope;

/// §7 error codes the app shows its own text for. Never carries a path or the CLI's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    NotFound,
    Unsafe,
    VersionUnsupported,
    /// `init.permissionMode` is not `default` (§3.4).
    UnsafeMode,
    /// `init.mcp_servers` has no connected `rfcode` (§3.4).
    BridgeUnavailable,
    SigninRequired,
    AccountIssue,
    GuardBypassed,
    /// `api_retry` with `rate_limit`/`overloaded`: the engine's existing code.
    RateLimit,
    Failed,
}

impl Code {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotFound => "claude_code_not_found",
            Self::Unsafe => "claude_code_unsafe",
            Self::VersionUnsupported => "claude_code_version_unsupported",
            Self::UnsafeMode => "claude_code_unsafe_mode",
            Self::BridgeUnavailable => "claude_code_bridge_unavailable",
            Self::SigninRequired => "claude_code_signin_required",
            Self::AccountIssue => "claude_code_account_issue",
            Self::GuardBypassed => "guard_bypassed",
            Self::RateLimit => "rate_limit_exceeded",
            Self::Failed => "claude_code_failed",
        }
    }
}

impl From<detect::DetectError> for Code {
    fn from(e: detect::DetectError) -> Self {
        use detect::DetectError as D;
        match e {
            D::NotFound => Self::NotFound,
            D::Unsafe => Self::Unsafe,
            D::VersionUnsupported => Self::VersionUnsupported,
            D::Failed => Self::Failed,
        }
    }
}
