use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use sha2::{Digest, Sha256};
use std::fmt;
use std::hash::{BuildHasher, Hasher};

pub const UI_PROTOCOL_VERSION: u32 = 1;
pub const UI_INVOKE_TIMEOUT_MS: u64 = 5000;
pub const REQUEST_BYTES: usize = 256 * 1024;
pub const PAGE_BYTES: usize = 256 * 1024;
pub const PAGE_ITEMS: usize = 100;
pub fn command_byte_limit(command: &str) -> Option<usize> {
    if !COMMANDS.contains(&command) {
        return None;
    }
    Some(match command {
        "rf_prompt_submit" => REQUEST_BYTES,
        "rf_operation_ack" => 24 * 1024,
        "rf_ui_attach" | "rf_conversation_page" | "rf_channel_ack" | "rf_ui_resync" => 4096,
        _ => 8192,
    })
}
pub const COMMANDS: &[&str] = &[
    "rf_ui_attach",
    "rf_channel_ack",
    "rf_ui_resync",
    "rf_conversation_page",
    "rf_conversation_create",
    "rf_conversation_select",
    "rf_conversation_rename",
    "rf_conversation_delete",
    "rf_project_choose",
    "rf_connection_check",
    "rf_connection_disconnect",
    "rf_prompt_submit",
    "rf_turn_stop",
    "rf_consent_review",
    "rf_approval_review",
    "rf_request_dismiss",
    "rf_link_open",
    "rf_preferences_update",
    "rf_operation_ack",
];

/// Fixed storage keeps the operation ledger's actual allocation independent of renderer strings.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Token<const N: usize> {
    bytes: [u8; N],
    len: u8,
}
impl<const N: usize> Token<N> {
    pub fn new(s: &str) -> Result<Self, RejectCode> {
        if s.is_empty()
            || s.len() > N
            || N > 255
            || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            return Err(RejectCode::InvalidRequest);
        }
        let mut bytes = [0; N];
        bytes[..s.len()].copy_from_slice(s.as_bytes());
        Ok(Self { bytes, len: s.len() as u8 })
    }
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).expect("ASCII token")
    }
}
impl<const N: usize> fmt::Debug for Token<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[opaque]")
    }
}
impl<const N: usize> Serialize for Token<N> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de, const N: usize> Deserialize<'de> for Token<N> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::new(&s).map_err(|_| de::Error::custom("invalid opaque token"))
    }
}
pub type Handle = Token<64>;
pub type ActionId = Token<64>;
pub type AckToken = Token<32>;
pub type Namespace = Token<24>;

/// Values crossing JavaScript are canonical decimal strings, including u64::MAX.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Decimal(pub u64);
impl Serialize for Decimal {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0.to_string())
    }
}
impl<'de> Deserialize<'de> for Decimal {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let value = s.parse::<u64>().map_err(|_| de::Error::custom("invalid decimal"))?;
        if value.to_string() != s {
            return Err(de::Error::custom("noncanonical decimal"));
        }
        Ok(Self(value))
    }
}
// Opaque identifiers are not permissions. Fresh independently keyed standard-library hashers
// hide counters/paths from the display boundary; no signing/credential cryptography is added.
pub fn opaque<const N: usize>() -> Token<N> {
    let mut a = std::collections::hash_map::RandomState::new().build_hasher();
    a.write_u8(1);
    let mut b = std::collections::hash_map::RandomState::new().build_hasher();
    b.write_u8(2);
    let text = format!("{:016x}{:016x}", a.finish(), b.finish());
    Token::new(&text[..N.min(text.len())]).expect("opaque length")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RejectCode {
    InvalidRequest,
    StaleView,
    StaleTarget,
    Busy,
    RateLimited,
    Capacity,
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OperationKind {
    ProjectChoose,
    ConsentReview,
    ApprovalReview,
    ConnectionCheck,
    ConnectionDisconnect,
    TurnStop,
    ConversationSave,
    LinkOpen,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Completed,
    Cancelled,
    Failed,
    Stale,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureCode {
    NativeUnavailable,
    PresentationFailed,
    StateRejected,
    PersistenceFailed,
    CleanupFailed,
    TransportUnavailable,
    OperationFailed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Queued,
    Presented,
    Settled,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum OperationReceipt {
    Accepted {
        accepted: bool,
        #[serde(rename = "opId")]
        op_id: Handle,
    },
    Rejected {
        accepted: bool,
        code: RejectCode,
    },
}
impl OperationReceipt {
    pub fn accepted(op_id: Handle) -> Self {
        Self::Accepted { accepted: true, op_id }
    }
    pub fn rejected(code: RejectCode) -> Self {
        Self::Rejected { accepted: false, code }
    }
    pub fn op_id(&self) -> Option<Handle> {
        match self {
            Self::Accepted { op_id, .. } => Some(*op_id),
            _ => None,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionContext {
    pub view_epoch: Decimal,
    pub client_action_id: ActionId,
    pub target_handle: Handle,
    pub revision: Decimal,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionRequest {
    pub context: ActionContext,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptRequest {
    pub context: ActionContext,
    pub text: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenameRequest {
    pub context: ActionContext,
    pub title: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    Dark,
    Light,
    System,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preferences {
    pub theme: Theme,
    pub font_scale: u16,
    pub wrap: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreferencesRequest {
    pub context: ActionContext,
    pub preferences: Preferences,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachRequest {
    pub protocol_version: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PageRequest {
    pub view_epoch: Decimal,
    pub conversation_handle: Handle,
    pub cursor: Option<Decimal>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Acknowledgement {
    pub op_id: Handle,
    pub ack_token: AckToken,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AckRequest {
    pub view_epoch: Decimal,
    pub acknowledgements: Vec<Acknowledgement>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ReceiptToken([u8; 32]);
impl ReceiptToken {
    pub fn from_entropy(bytes: [u8; 16]) -> Self {
        let mut out = [0; 32];
        let hex = b"0123456789abcdef";
        for (i, b) in bytes.iter().enumerate() {
            out[2 * i] = hex[(b >> 4) as usize];
            out[2 * i + 1] = hex[(b & 15) as usize];
        }
        Self(out)
    }
    pub fn constant_eq(&self, other: &Self) -> bool {
        let mut diff = 0u8;
        for i in 0..32 {
            diff |= std::hint::black_box(self.0[i]) ^ std::hint::black_box(other.0[i]);
        }
        std::hint::black_box(diff) == 0
    }
}
impl fmt::Debug for ReceiptToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[protected receipt]")
    }
}
impl Serialize for ReceiptToken {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(std::str::from_utf8(&self.0).expect("hex"))
    }
}
impl<'de> Deserialize<'de> for ReceiptToken {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(de::Error::custom("invalid receipt"));
        }
        let mut bytes = [0; 32];
        bytes.copy_from_slice(s.as_bytes());
        Ok(Self(bytes))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChannelReceipt {
    pub seq: Decimal,
    pub receipt_token: ReceiptToken,
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ChannelState {
    Ok,
    Saturated,
    ReplaceRequired,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChannelAckRequest {
    pub view_epoch: Decimal,
    pub attach_generation: Decimal,
    pub receipts: Vec<ChannelReceipt>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResyncRequest {
    pub view_epoch: Decimal,
    pub attach_generation: Decimal,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AckReceipt {
    pub acknowledged: bool,
    pub code: Option<RejectCode>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "request", rename_all = "camelCase", deny_unknown_fields)]
pub enum UiCommand {
    ConversationCreate(ActionRequest),
    ConversationSelect(ActionRequest),
    ConversationRename(RenameRequest),
    ConversationDelete(ActionRequest),
    ProjectChoose(ActionRequest),
    ConnectionCheck(ActionRequest),
    ConnectionDisconnect(ActionRequest),
    PromptSubmit(PromptRequest),
    TurnStop(ActionRequest),
    ConsentReview(ActionRequest),
    ApprovalReview(ActionRequest),
    RequestDismiss(ActionRequest),
    LinkOpen(ActionRequest),
    PreferencesUpdate(PreferencesRequest),
}
impl UiCommand {
    pub fn context(&self) -> &ActionContext {
        match self {
            Self::ConversationCreate(x)
            | Self::ConversationSelect(x)
            | Self::ConversationDelete(x)
            | Self::ProjectChoose(x)
            | Self::ConnectionCheck(x)
            | Self::ConnectionDisconnect(x)
            | Self::TurnStop(x)
            | Self::ConsentReview(x)
            | Self::ApprovalReview(x)
            | Self::RequestDismiss(x)
            | Self::LinkOpen(x) => &x.context,
            Self::ConversationRename(x) => &x.context,
            Self::PromptSubmit(x) => &x.context,
            Self::PreferencesUpdate(x) => &x.context,
        }
    }
    pub fn kind(&self) -> OperationKind {
        match self {
            Self::ProjectChoose(_) => OperationKind::ProjectChoose,
            Self::ConsentReview(_) => OperationKind::ConsentReview,
            Self::ApprovalReview(_) | Self::RequestDismiss(_) => OperationKind::ApprovalReview,
            Self::ConnectionCheck(_) => OperationKind::ConnectionCheck,
            Self::ConnectionDisconnect(_) => OperationKind::ConnectionDisconnect,
            Self::TurnStop(_) => OperationKind::TurnStop,
            Self::LinkOpen(_) => OperationKind::LinkOpen,
            _ => OperationKind::ConversationSave,
        }
    }
    pub fn is_safety(&self) -> bool {
        matches!(self, Self::TurnStop(_) | Self::ConnectionDisconnect(_))
    }
    pub fn digest(&self) -> Result<[u8; 32], RejectCode> {
        // Closed enum serialization fixes kind/field order. Epoch/action id are transport-only.
        let mut clone = self.clone();
        let c = match &mut clone {
            Self::ConversationCreate(x)
            | Self::ConversationSelect(x)
            | Self::ConversationDelete(x)
            | Self::ProjectChoose(x)
            | Self::ConnectionCheck(x)
            | Self::ConnectionDisconnect(x)
            | Self::TurnStop(x)
            | Self::ConsentReview(x)
            | Self::ApprovalReview(x)
            | Self::RequestDismiss(x)
            | Self::LinkOpen(x) => &mut x.context,
            Self::ConversationRename(x) => &mut x.context,
            Self::PromptSubmit(x) => &mut x.context,
            Self::PreferencesUpdate(x) => &mut x.context,
        };
        c.view_epoch = Decimal(0);
        c.client_action_id = Token::new("canonical").expect("constant");
        let bytes = serde_json::to_vec(&clone).map_err(|_| RejectCode::InvalidRequest)?;
        Ok(Sha256::digest(&bytes).into())
    }
    pub fn validate(&self) -> Result<(), RejectCode> {
        if let Self::PromptSubmit(x) = self
            && (x.text.is_empty() || x.text.len() > 32 * 1024 || x.text.contains('\0'))
        {
            return Err(RejectCode::InvalidRequest);
        }
        if let Self::ConversationRename(x) = self
            && (x.title.is_empty() || x.title.chars().count() > 120 || x.title.chars().any(char::is_control))
        {
            return Err(RejectCode::InvalidRequest);
        }
        if let Self::PreferencesUpdate(x) = self
            && !(75..=150).contains(&x.preferences.font_scale)
        {
            return Err(RejectCode::InvalidRequest);
        }
        if serde_json::to_vec(self).map_err(|_| RejectCode::InvalidRequest)?.len() > REQUEST_BYTES {
            return Err(RejectCode::InvalidRequest);
        }
        Ok(())
    }
}
pub fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, RejectCode> {
    if bytes.len() > REQUEST_BYTES {
        return Err(RejectCode::InvalidRequest);
    }
    let mut d = serde_json::Deserializer::from_slice(bytes);
    let value = T::deserialize(&mut d).map_err(|_| RejectCode::InvalidRequest)?;
    d.end().map_err(|_| RejectCode::InvalidRequest)?;
    Ok(value)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settled {
    pub op_id: Handle,
    pub kind: OperationKind,
    pub outcome: Outcome,
    pub failure_code: Option<FailureCode>,
    pub ack_token: AckToken,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationView {
    pub op_id: Handle,
    pub kind: OperationKind,
    pub phase: Phase,
    pub client_action_ids: Vec<ActionId>,
    pub terminal: Option<Settled>,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RejectedAction {
    pub client_action_id: ActionId,
    pub not_executed: bool,
}
