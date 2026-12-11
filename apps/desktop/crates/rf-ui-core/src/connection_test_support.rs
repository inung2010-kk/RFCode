use rf_code_state::{AppState, ConnectionState, ConnectionStatus, ExecutionPolicy, KindCapability};
pub(crate) fn connect_for_tests(
    state: &mut AppState,
    generation: rf_code_state::Generation,
    out: &[rf_code_state::Command],
) {
    use rf_code_state::{Command, EngineEvent, Input, ReplyBody};
    for command in out {
        let (op, body) = match command {
            Command::ListConnections { op, .. } => (
                *op,
                ReplyBody::Connections {
                    kinds: vec![],
                    active: ConnectionStatus {
                        seq: 0,
                        kind: Some("claude_code".into()),
                        state: ConnectionState::Ready,
                        code: None,
                        model: None,
                        key_hint: None,
                    },
                },
            ),
            Command::ConnectionCapabilities { op, .. } => (
                *op,
                ReplyBody::Capabilities(vec![KindCapability {
                    kind: "claude_code".into(),
                    can_login: true,
                    can_chat: true,
                    policy: ExecutionPolicy::Fixture,
                }]),
            ),
            _ => continue,
        };
        state.reduce(Input::Engine { generation, event: EngineEvent::Reply { op, result: Ok(body) } });
    }
}
