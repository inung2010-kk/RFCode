import Testing
import RFEngineKit
@testable import RFCodeUI

private actor FakeEngine: EngineShutdown {
    private(set) var calls = 0
    func shutdownForTermination() async { calls += 1 }
}

@MainActor private final class Replies { var values: [Bool] = [] }

@MainActor
@Suite struct TerminationCoordinatorTests {
    @Test func withoutEngineQuitsNow() {
        let replies = Replies()
        #expect(TerminationCoordinator(shutdown: nil).shouldTerminate { replies.values.append($0) } == .now)
        #expect(replies.values.isEmpty)
    }

    @Test func waitsForEngineThenRepliesOnce() async {
        let engine = FakeEngine()
        let coordinator = TerminationCoordinator(shutdown: engine)
        let replies = Replies()
        let (stream, done) = AsyncStream<Void>.makeStream()
        let reply: @MainActor @Sendable (Bool) -> Void = { replies.values.append($0); done.yield() }

        #expect(coordinator.shouldTerminate(reply: reply) == .later)
        // A second quit while waiting neither restarts shutdown nor replies again.
        #expect(coordinator.shouldTerminate(reply: reply) == .later)
        for await _ in stream { break }
        for _ in 0..<10 { await Task.yield() }
        #expect(replies.values == [true])
        #expect(await engine.calls == 1)
    }
}
