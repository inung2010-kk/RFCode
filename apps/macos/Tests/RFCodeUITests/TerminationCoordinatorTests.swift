import Testing
import RFEngineKit
@testable import RFCodeUI

private actor FakeEngine: EngineShutdown {
    private(set) var calls = 0
    func shutdownForTermination() async {
        calls += 1
        await Task.yield()
    }
}

@MainActor
private final class Replies {
    var values: [Bool] = []
}

@MainActor
@Suite struct TerminationCoordinatorTests {
    @Test func withoutEngineQuitsNow() {
        let coordinator = TerminationCoordinator(shutdown: nil)
        let replies = Replies()
        #expect(coordinator.shouldTerminate { replies.values.append($0) } == .now)
        #expect(replies.values.isEmpty)
    }

    @Test func waitsForEngineThenRepliesOnce() async {
        let engine = FakeEngine()
        let coordinator = TerminationCoordinator(shutdown: engine)
        let replies = Replies()
        let done = AsyncStream<Void>.makeStream()
        let reply: @MainActor @Sendable (Bool) -> Void = { replies.values.append($0); done.continuation.yield() }

        #expect(coordinator.shouldTerminate(reply: reply) == .later)
        // A second quit while waiting neither restarts shutdown nor replies again.
        #expect(coordinator.shouldTerminate(reply: reply) == .later)

        var iterator = done.stream.makeAsyncIterator()
        _ = await iterator.next()
        for _ in 0..<10 { await Task.yield() }
        #expect(replies.values == [true])
        #expect(await engine.calls == 1)
    }
}
