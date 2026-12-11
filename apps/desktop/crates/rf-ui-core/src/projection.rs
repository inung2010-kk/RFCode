//! No output parsing, raw RPC, HOME or original approval payload crosses this boundary.
use crate::dto::*;
use rf_code_state::{AppState, Message, Notice, SendBlock};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DisplayText {
    Text { text: String },
    Protected,
}
pub fn text(s: &str) -> DisplayText {
    let lower = s.to_ascii_lowercase();
    if s.len() > 16 * 1024
        || s.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        || [
            "/users/",
            "/home/",
            ".codex",
            ".env",
            "authorization",
            "api_key",
            "api-key",
            "password",
            "bearer ",
            "secret",
            "token=",
            "sk-",
            "-----begin",
        ]
        .iter()
        .any(|p| lower.contains(p))
    {
        DisplayText::Protected
    } else {
        DisplayText::Text { text: s.to_owned() }
    }
}
pub fn path_label(path: &str, project: &str) -> DisplayText {
    let prefix = format!("{}/", project.trim_end_matches('/'));
    if let Some(relative) = path.strip_prefix(&prefix)
        && relative.split('/').all(|s| s != "..")
    {
        return text(relative);
    }
    DisplayText::Protected
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationView {
    pub handle: Handle,
    pub title: DisplayText,
    pub updated_ms: Decimal,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageView {
    pub handle: Handle,
    pub role: Role,
    pub content: DisplayText,
}
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Role {
    User,
    Assistant,
    Notice,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectView {
    pub handle: Handle,
    pub label: DisplayText,
    pub branch: Option<DisplayText>,
}
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionView {
    NotConnected,
    Checking,
    Ready,
    Error,
    Locked,
}
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Badge {
    Running,
    WaitingForYourApproval,
    Stopped,
    Error,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPreview {
    pub handle: Handle,
    pub revision: Decimal,
    pub protected: bool,
    pub question_count: usize,
    pub answer_window_seconds: u32,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnView {
    pub handle: Handle,
    pub stopping: bool,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub revision: Decimal,
    pub window_handle: Handle,
    pub replay_namespace: Namespace,
    pub next_action_number: Option<Decimal>,
    pub project: Option<ProjectView>,
    pub connection: ConnectionView,
    pub active_conversation_handle: Handle,
    pub conversations: Vec<ConversationView>,
    pub messages: Vec<MessageView>,
    pub turn: Option<TurnView>,
    pub badge: Option<Badge>,
    pub requests: Vec<RequestPreview>,
    pub consent_handle: Handle,
    pub consent_accepted: bool,
    pub send_enabled: bool,
    pub operations: Vec<OperationView>,
    pub rejected_actions: Vec<RejectedAction>,
    pub preferences: Preferences,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub conversation_handle: Handle,
    pub messages: Vec<MessageView>,
    pub next_cursor: Option<Decimal>,
}
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DisplayErrorCode {
    InvalidRequest,
    Unavailable,
    StateRejected,
    ProtectedContent,
    ResyncRequired,
}
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum UiEvent {
    Snapshot {
        snapshot: Box<Snapshot>,
    },
    ConversationChanged,
    MessageDelta {
        message: MessageView,
    },
    ItemChanged,
    ApprovalOpened {
        request: RequestPreview,
    },
    ApprovalClosed {
        request_handle: Handle,
    },
    ConsentChanged {
        accepted: bool,
    },
    ConnectionChanged {
        connection: ConnectionView,
    },
    StallNotice {
        active: bool,
    },
    TurnEnded,
    DisplayError {
        code: DisplayErrorCode,
    },
    ResyncRequired,
    OperationSettled {
        #[serde(flatten)]
        operation: Settled,
    },
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope {
    pub ui_protocol_version: u32,
    pub view_epoch: Decimal,
    pub attach_generation: Decimal,
    pub connection_generation: Decimal,
    pub sequence: Decimal,
    pub seq: Decimal,
    pub channel_state: ChannelState,
    pub event: UiEvent,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelEnvelope {
    #[serde(flatten)]
    pub envelope: Envelope,
    pub receipt_token: ReceiptToken,
}
pub fn message(message: &Message, handle: Handle) -> MessageView {
    match message {
        Message::User { text: s, .. } => MessageView { handle, role: Role::User, content: text(s) },
        Message::Agent { text: s, .. } => MessageView { handle, role: Role::Assistant, content: text(s) },
        Message::Notice(n) => MessageView {
            handle,
            role: Role::Notice,
            content: match n {
                Notice::TurnCancelled => DisplayText::Text { text: "Stopped".into() },
                // Structured item payloads and errors require their own safe typed projection.
                _ => DisplayText::Protected,
            },
        },
    }
}
pub fn badge(state: &AppState) -> Option<Badge> {
    if state.codex_pending().is_some() || state.pending_approval().is_some() {
        Some(Badge::WaitingForYourApproval)
    } else if state.turn().is_some() {
        Some(Badge::Running)
    } else {
        match state.messages().last() {
            Some(Message::Notice(Notice::TurnCancelled)) => Some(Badge::Stopped),
            Some(Message::Notice(Notice::TurnFailed(_) | Notice::EngineFailed(_) | Notice::CodexError { .. })) => {
                Some(Badge::Error)
            }
            _ => None,
        }
    }
}
pub fn send_enabled(state: &AppState) -> bool {
    state.can_send() && state.send_block() != Some(SendBlock::NoFolder)
}
