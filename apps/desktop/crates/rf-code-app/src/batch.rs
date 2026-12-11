//! Engine event batching for the UI (G2-N).
//!
//! The background worker takes everything already waiting in the generation's queue, bounded by a
//! time budget and a count, and merges each run of consecutive `AgentChunk`s of one generation and
//! session into one chunk. The foreground then reduces a short batch and remeasures the growing
//! message once per batch, instead of once per 64 raw chunks. Any other event (reply, approval,
//! connection, stop) ends a run, so the order of every non-chunk event is kept exactly.
//! GPUI-free so it can be tested here.

use std::time::{Duration, Instant};

use rf_code_state::{EngineEvent, Input};

/// Longest the worker keeps collecting after the first event, so a constant stream still reaches
/// the screen every few milliseconds and the foreground is never handed an unbounded batch.
pub const DRAIN_BUDGET: Duration = Duration::from_millis(8);
/// Raw events taken per wake at most (the queue holds 1024; a full queue is one wake).
pub const DRAIN_MAX: usize = 4096;
/// Payload bytes taken per wake (G2N-M1). Large chunks arriving back to back would otherwise merge
/// into one string of tens of MiB for a single foreground frame. The first event is always taken,
/// and taking stops once this many bytes are in the batch, so one wake holds at most this plus one
/// event; the rest stays queued, in order, for the next wake. 1 KiB chunks never reach it.
pub const DRAIN_MAX_BYTES: usize = 2 << 20;

/// Bytes an event adds to a batch: the same count the engine client's event queue uses
/// (G2N-R3), so a wake never takes more than the queue's own byte ceiling would admit.
fn payload_bytes(input: &Input) -> usize {
    rf_engine_client::input_bytes(input)
}

/// Append `input`, merging it into the previous entry when both are chunks of the same generation
/// and session. The reducer appends chunk text to the turn's last message, so one merged chunk
/// reduces to the same state as the run it replaces.
pub fn push_coalesced(batch: &mut Vec<Input>, input: Input) {
    if let (
        Some(Input::Engine {
            generation: last_gen,
            event: EngineEvent::AgentChunk { session_id: last_session, text: so_far },
        }),
        Input::Engine { generation, event: EngineEvent::AgentChunk { session_id, text } },
    ) = (batch.last_mut(), &input)
        && last_gen == generation
        && last_session == session_id
    {
        so_far.push_str(text);
        return;
    }
    batch.push(input);
}

/// Collect one batch: `first` plus whatever `next` yields without waiting, until it is empty, the
/// budget is spent, `max` raw events were taken or `max_bytes` payload bytes are in the batch.
pub fn collect(
    first: Input,
    mut next: impl FnMut() -> Option<Input>,
    budget: Duration,
    max: usize,
    max_bytes: usize,
) -> Vec<Input> {
    let started = Instant::now();
    let mut batch = Vec::new();
    let mut bytes = payload_bytes(&first);
    push_coalesced(&mut batch, first);
    let mut taken = 1;
    while taken < max && bytes < max_bytes && started.elapsed() < budget {
        let Some(input) = next() else { break };
        bytes = bytes.saturating_add(payload_bytes(&input));
        push_coalesced(&mut batch, input);
        taken += 1;
    }
    batch
}

#[cfg(test)]
mod tests {
    use super::*;
    use rf_code_state::{
        AppState, ApprovalRequest, EnginePhase, EngineStop, Generation, OpId, ReplyBody, RequestId, StopReason,
    };

    fn chunk(generation: u64, session: &str, text: &str) -> Input {
        Input::Engine {
            generation: Generation(generation),
            event: EngineEvent::AgentChunk { session_id: session.into(), text: text.into() },
        }
    }

    fn reply(op: u64) -> Input {
        Input::Engine {
            generation: Generation(1),
            event: EngineEvent::Reply {
                op: OpId(op),
                result: Ok(ReplyBody::PromptFinished { stop_reason: StopReason::EndTurn }),
            },
        }
    }

    fn approval(id: &str) -> Input {
        Input::Engine {
            generation: Generation(1),
            event: EngineEvent::PermissionRequested(ApprovalRequest {
                request_id: RequestId::Str(id.into()),
                session_id: "s".into(),
                tool_call_id: None,
                title: None,
                target: None,
                content_hash: None,
                options: Vec::new(),
                raw_params: "{}".into(),
            }),
        }
    }

    fn collect_all(inputs: Vec<Input>) -> Vec<Input> {
        let mut rest = inputs.into_iter();
        let first = rest.next().expect("one input");
        collect(first, || rest.next(), Duration::from_secs(5), usize::MAX, usize::MAX)
    }

    #[test]
    fn consecutive_chunks_merge_and_other_events_keep_their_place() {
        let stop = Input::Engine { generation: Generation(1), event: EngineEvent::Stopped(EngineStop::BacklogFull) };
        let batch = collect_all(vec![
            chunk(1, "s", "a"),
            chunk(1, "s", "b"),
            approval("p1"),
            chunk(1, "s", "c"),
            chunk(1, "s", "d"),
            reply(7),
            chunk(1, "s", "e"),
            stop.clone(),
            chunk(1, "s", "late"),
        ]);
        assert_eq!(
            batch,
            vec![
                chunk(1, "s", "ab"),
                approval("p1"),
                chunk(1, "s", "cd"),
                reply(7),
                chunk(1, "s", "e"),
                stop,
                chunk(1, "s", "late"),
            ]
        );
    }

    #[test]
    fn chunks_of_another_generation_or_session_never_merge() {
        let batch = collect_all(vec![chunk(1, "s", "a"), chunk(2, "s", "b"), chunk(2, "t", "c"), chunk(2, "t", "d")]);
        assert_eq!(batch, vec![chunk(1, "s", "a"), chunk(2, "s", "b"), chunk(2, "t", "cd")]);
    }

    #[test]
    fn count_cap_and_budget_bound_one_wake() {
        let mut n = 0;
        let batch = collect(
            chunk(1, "s", "0"),
            || {
                n += 1;
                Some(reply(n))
            },
            Duration::from_secs(5),
            10,
            usize::MAX,
        );
        assert_eq!(batch.len(), 10, "first + 9 more, then the cap");
        let batch = collect(chunk(1, "s", "0"), || Some(reply(1)), Duration::ZERO, usize::MAX, usize::MAX);
        assert_eq!(batch.len(), 1, "a spent budget takes nothing more");
    }

    /// T-N4 (G2N-M1): 1 MiB chunks stop at the 2 MiB byte cap; the rest come on the next wakes,
    /// in order, and nothing is lost. A single event over the cap is still taken alone.
    #[test]
    fn t_n4_byte_cap_cuts_a_wake_and_keeps_the_rest_in_order() {
        const MIB: usize = 1 << 20;
        let queue: Vec<Input> =
            (0..7u8).map(|i| chunk(1, "", &String::from_utf8(vec![b'a' + i; MIB]).unwrap())).collect();
        let mut rest = queue.clone().into_iter();
        let mut wakes = Vec::new();
        while let Some(first) = rest.next() {
            wakes.push(collect(first, || rest.next(), Duration::from_secs(5), DRAIN_MAX, DRAIN_MAX_BYTES));
        }
        let sizes: Vec<usize> = wakes.iter().map(|batch| batch.iter().map(payload_bytes).sum()).collect();
        assert_eq!(sizes, [2 * MIB, 2 * MIB, 2 * MIB, MIB], "each wake stops at the cap");
        assert!(wakes.iter().all(|batch| batch.len() == 1), "a wake's chunks still merge");
        let joined: String = wakes
            .into_iter()
            .flatten()
            .map(|input| match input {
                Input::Engine { event: EngineEvent::AgentChunk { text, .. }, .. } => text,
                other => panic!("{other:?}"),
            })
            .collect();
        let expected: String = queue
            .into_iter()
            .map(|input| match input {
                Input::Engine { event: EngineEvent::AgentChunk { text, .. }, .. } => text,
                other => panic!("{other:?}"),
            })
            .collect();
        assert!(joined == expected, "lossless and ordered across wakes");

        // One oversized event is never refused; it simply ends its wake.
        let big = chunk(1, "", &"x".repeat(3 * MIB));
        let batch = collect(big, || Some(reply(1)), Duration::from_secs(5), DRAIN_MAX, DRAIN_MAX_BYTES);
        assert_eq!(batch.len(), 1);
        // Small chunks are not affected: 1024 × 1 KiB is one wake.
        let mut small = (0..1024).map(|_| chunk(1, "", &"y".repeat(1024)));
        let first = small.next().unwrap();
        let batch = collect(first, || small.next(), Duration::from_secs(5), DRAIN_MAX, DRAIN_MAX_BYTES);
        assert_eq!(batch.iter().map(payload_bytes).sum::<usize>(), 1 << 20);
    }

    /// G2N-R3: the batch counts the same bytes as the engine client's queue, including a string
    /// approval request id and a remote error message.
    #[test]
    fn r3_payload_bytes_match_the_event_queue() {
        let approval = Input::Engine {
            generation: Generation(1),
            event: EngineEvent::PermissionRequested(rf_code_state::ApprovalRequest {
                request_id: rf_code_state::RequestId::Str("r".repeat(100)),
                session_id: String::new(),
                tool_call_id: None,
                title: None,
                target: None,
                content_hash: None,
                options: Vec::new(),
                raw_params: "{}".into(),
            }),
        };
        assert_eq!(payload_bytes(&approval), 102);
        let error = Input::Engine {
            generation: Generation(1),
            event: EngineEvent::Reply {
                op: rf_code_state::OpId(1),
                result: Err(rf_code_state::ReplyError::Remote { code: -1, message: "m".repeat(50) }),
            },
        };
        assert_eq!(payload_bytes(&error), 50);
        for input in [approval, error, chunk(1, "s", "abc")] {
            assert_eq!(payload_bytes(&input), rf_engine_client::input_bytes(&input));
        }
    }

    /// The merged batch reduces to exactly the state of the raw stream.
    #[test]
    fn merged_batch_reduces_to_the_same_state() {
        // The same reducer-only handshake as the dev seed: ready on session "s", one turn open.
        fn ready_streaming() -> AppState {
            use rf_code_state::{Folder, FolderIdentity, WorkspaceInfo};
            let folder = Folder {
                path: "/Users/example/Projects/App".into(),
                identity: FolderIdentity { dev: "1".into(), ino: "2".into(), birth_sec: "3".into(), birth_nsec: 0 },
            };
            let mut state = AppState::new();
            state.reduce(Input::OpenFolder { folder: folder.clone(), now_ms: 0 });
            state.reduce(Input::SavesFlushed { ok: true });
            let generation = state.generation();
            assert_eq!(generation, Generation(1));
            let engine = |event| Input::Engine { generation, event };
            if let EnginePhase::Starting { op } = state.phase().clone() {
                state.reduce(engine(EngineEvent::Reply { op, result: Ok(ReplyBody::Initialized) }));
            }
            if let EnginePhase::Binding { op } = state.phase().clone() {
                let opened = ReplyBody::WorkspaceOpened(WorkspaceInfo { folder, branch: None });
                let out = state.reduce(engine(EngineEvent::Reply { op, result: Ok(opened) }));
                crate::connection_view::connect_for_tests(&mut state, generation, &out);
            }
            if let rf_code_state::Session::Opening { op } = state.active().session().clone() {
                let created = ReplyBody::SessionCreated { session_id: "s".into() };
                state.reduce(engine(EngineEvent::Reply { op, result: Ok(created) }));
            }
            state.reduce(Input::SetDraft("hi".into()));
            state.reduce(Input::Submit { now_ms: 0 });
            assert!(state.turn().is_some());
            state
        }
        let raw: Vec<Input> = (0..500).map(|i| chunk(1, "s", &format!("{i},"))).chain([approval("p1")]).collect();
        let mut one_by_one = ready_streaming();
        for input in raw.clone() {
            one_by_one.reduce(input);
        }
        let mut merged = ready_streaming();
        let batch = collect_all(raw);
        assert_eq!(batch.len(), 2);
        for input in batch {
            merged.reduce(input);
        }
        assert_eq!(one_by_one.messages(), merged.messages());
        assert_eq!(one_by_one.pending_approval(), merged.pending_approval());
        assert!(one_by_one.messages().iter().any(|m| matches!(m, rf_code_state::Message::Agent { .. })));
    }
}
