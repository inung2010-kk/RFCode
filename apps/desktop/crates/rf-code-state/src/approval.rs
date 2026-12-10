use crate::ids::RequestId;

/// ACP permission option kind. Unknown kinds are kept as text and never chosen.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum OptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    Other(String),
}

impl OptionKind {
    /// ACP wire value (`allow_once`, …). Anything else becomes `Other` with the text unchanged.
    pub fn from_wire(kind: &str) -> Self {
        match kind {
            "allow_once" => Self::AllowOnce,
            "allow_always" => Self::AllowAlways,
            "reject_once" => Self::RejectOnce,
            "reject_always" => Self::RejectAlways,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// One option the engine offered, as sent.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: OptionKind,
}

/// A `session/request_permission` from the engine. The client fills the display fields it can
/// read and puts the params object's original text in `raw_params`; the state stores the whole
/// value unchanged and hands it to the UI as is (ADR 0007 §3.3: the UI does not re-interpret or
/// rebuild the engine's params, target or hash).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub request_id: RequestId,
    pub session_id: String,
    pub tool_call_id: Option<String>,
    pub title: Option<String>,
    /// What the tool acts on (file path or command), as the engine named it.
    pub target: Option<String>,
    /// The engine's digest of the call, as the engine wrote it.
    pub content_hash: Option<String>,
    pub options: Vec<PermissionOption>,
    /// The params object's original text, unchanged.
    pub raw_params: String,
}

/// What the user chose. There is no "allow always" (ADR 0002 §4.3: not in the first release).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Decision {
    AllowOnce,
    Deny,
}

/// The ACP answer to send. `Selected` carries one of the engine's own option ids.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PermissionOutcome {
    Selected { option_id: String },
    Cancelled,
}

/// The answer for `decision` from the engine's own options.
///
/// - Allow: the first `allow_once` option, or `None` when the engine offered none (then nothing
///   may be sent as an allow).
/// - Deny: the first `reject_once` option, else `Cancelled`. Never `None`: refusing is always
///   possible. `reject_always` is not picked, as it would store a rule.
pub fn choose_outcome(options: &[PermissionOption], decision: Decision) -> Option<PermissionOutcome> {
    let first = |kind: OptionKind| options.iter().find(|o| o.kind == kind);
    match decision {
        Decision::AllowOnce => {
            first(OptionKind::AllowOnce).map(|o| PermissionOutcome::Selected { option_id: o.option_id.clone() })
        }
        Decision::Deny => {
            Some(first(OptionKind::RejectOnce).map_or(PermissionOutcome::Cancelled, |o| PermissionOutcome::Selected {
                option_id: o.option_id.clone(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opt(id: &str, kind: &str) -> PermissionOption {
        PermissionOption { option_id: id.into(), name: format!("name of {id}"), kind: OptionKind::from_wire(kind) }
    }

    #[test]
    fn allow_uses_the_engines_allow_once_id_verbatim() {
        let options = [opt("always ✓", "allow_always"), opt("opt-1 ✓ 한", "allow_once"), opt("no", "reject_once")];
        assert_eq!(
            choose_outcome(&options, Decision::AllowOnce),
            Some(PermissionOutcome::Selected { option_id: "opt-1 ✓ 한".into() })
        );
    }

    #[test]
    fn allow_without_an_allow_once_option_is_impossible() {
        let options = [opt("a", "allow_always"), opt("b", "Allow_Once"), opt("c", "reject_once")];
        assert_eq!(choose_outcome(&options, Decision::AllowOnce), None);
        assert_eq!(choose_outcome(&[], Decision::AllowOnce), None);
    }

    #[test]
    fn deny_prefers_reject_once_and_otherwise_cancels() {
        let with = [opt("a", "allow_once"), opt("r-always", "reject_always"), opt("r1", "reject_once")];
        assert_eq!(choose_outcome(&with, Decision::Deny), Some(PermissionOutcome::Selected { option_id: "r1".into() }));
        let without = [opt("a", "allow_once"), opt("r-always", "reject_always")];
        assert_eq!(choose_outcome(&without, Decision::Deny), Some(PermissionOutcome::Cancelled));
        assert_eq!(choose_outcome(&[], Decision::Deny), Some(PermissionOutcome::Cancelled));
    }

    #[test]
    fn unknown_kinds_keep_their_text() {
        assert_eq!(OptionKind::from_wire("allow_sometimes"), OptionKind::Other("allow_sometimes".into()));
        assert_eq!(OptionKind::from_wire("reject_once"), OptionKind::RejectOnce);
    }
}
