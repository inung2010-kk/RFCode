/// One engine run. Every restart gets the next value; inputs tagged with an older one are stale
/// (RFEngineKit: one `JSONRPCConnection` per generation, never reused).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Generation(pub u64);

/// A request the state asked the client to send and expects a reply to. The client keeps the map
/// from its wire id to this token; the state never sees wire ids it assigned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OpId(pub u64);

/// The id of a request the engine sent us, exactly as it came (JSON-RPC allows numbers and
/// strings). `Int(1)` and `Str("1")` are different ids.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RequestId {
    Int(i64),
    Str(String),
}

/// A conversation. New ones take the creation time in ms (bumped to stay unique), so ids from
/// earlier launches, which are file names, never repeat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConvId(pub u64);
