import Foundation
import Testing
@testable import RFEngineKit

/// S6b-0: fan-out of engine notifications by method. Driven by a hand-made source (no pipes), plus one
/// run on a real `JSONRPCConnection` fed by `FakeEngine`.
@Suite struct NotificationRouterTests {
    typealias Item = (IncomingNotification, Data?)

    private static func source() -> (AsyncStream<Item>, AsyncStream<Item>.Continuation) {
        AsyncStream<Item>.makeStream(bufferingPolicy: .unbounded)
    }

    private static func data(_ text: String) -> Data { Data(text.utf8) }

    /// Reads everything the subscription delivers, and the error it ended with. A subscription that never ends
    /// (a lost finish) fails the test after 5 s instead of hanging the run.
    private static func drain(_ sub: NotificationSubscription) async -> ([String], (any Error)?) {
        let reader = Task { () -> ([String], (any Error)?) in
            var seen: [String] = []
            do {
                for try await params in sub { seen.append(params.map { String(decoding: $0, as: UTF8.self) } ?? "nil") }
                return (seen, nil)
            } catch { return (seen, error) }
        }
        let watchdog = Task {
            try await Task.sleep(for: .seconds(5))
            Issue.record("subscription never ended")
            reader.cancel()
        }
        defer { watchdog.cancel() }
        return await reader.value
    }

    @Test func releasingRouterFinishesSubscriptions() async {
        let (stream, input) = Self.source()
        var router: NotificationRouter? = await NotificationRouter(stream)
        weak let released = router
        let subscription = await router!.subscribe(.update)
        router = nil
        let (items, failure) = await Self.drain(subscription)
        #expect(released == nil)
        #expect(items.isEmpty && failure == nil)
        // Keep the upstream open until after the subscription has finished.
        input.finish()
    }

    @Test func routesByMethodAndFansOut() async {
        let (stream, input) = Self.source()
        let router = await NotificationRouter(stream)
        let first = await router.subscribe(.update), second = await router.subscribe(.update)
        let errors = await router.subscribe(.error)
        input.yield((.update, Self.data("a")))
        input.yield((.error, Self.data("e")))
        input.yield((.update, nil))
        input.finish()
        await router.waitUntilSourceEnds()
        #expect(await Self.drain(first).0 == ["a", "nil"])
        #expect(await Self.drain(second).0 == ["a", "nil"])
        let (got, failure) = await Self.drain(errors)
        #expect(got == ["e"] && failure == nil)  // the source ending is a normal end, not an error
    }

    @Test func notificationsWithoutSubscriberAreCountedOnly() async {
        let (stream, input) = Self.source()
        let router = await NotificationRouter(stream)
        let updates = await router.subscribe(.update)
        input.yield((.auth, Self.data("secret-looking params")))
        input.yield((.auth, nil))
        input.yield((.accounts, nil))
        input.yield((.update, Self.data("u")))
        input.finish()
        await router.waitUntilSourceEnds()
        #expect(await router.unrouted == [.auth: 2, .accounts: 1])
        #expect(await Self.drain(updates).0 == ["u"])
    }

    @Test func overflowEndsOnlyThatSubscriptionWithAnError() async {
        let (stream, input) = Self.source()
        let router = await NotificationRouter(stream, bufferLimit: 2)
        let slow = await router.subscribe(.update)   // never read until the end
        let other = await router.subscribe(.error)
        for i in 0..<5 { input.yield((.update, Self.data("u\(i)"))) }
        input.yield((.error, Self.data("e0")))
        input.yield((.error, Self.data("e1")))
        input.finish()
        await router.waitUntilSourceEnds()  // the pump was not held up by the slow subscriber
        let (queued, failure) = await Self.drain(slow)
        #expect(queued == ["u0", "u1"])
        #expect(failure as? RouterError == .overflow)
        #expect(await Self.drain(other).0 == ["e0", "e1"])
        #expect(await router.overflowed == [.update: 1])
        #expect(await router.unrouted[.update] == 2)  // u3, u4 arrived after the cut: nobody left to take them
    }

    @Test func endingTheIterationUnsubscribes() async throws {
        let (stream, input) = Self.source()
        let router = await NotificationRouter(stream)
        let reader = Task { () -> Int in
            var count = 0
            for try await _ in await router.subscribe(.auth) { count += 1; if count == 1 { break } }
            return count
        }
        try await Self.waitUntil { await router.subscriberCount(.auth) > 0 }
        input.yield((.auth, nil))
        #expect(try await reader.value == 1)
        try await Self.waitUntil { await router.subscriberCount(.auth) == 0 }
        input.yield((.auth, nil))
        input.finish()
        await router.waitUntilSourceEnds()
        #expect(await router.unrouted[.auth] == 1)
    }

    @Test func cancellingTheReaderUnsubscribes() async throws {
        let (stream, input) = Self.source()
        let router = await NotificationRouter(stream)
        let reader = Task { for try await _ in await router.subscribe(.error) {} }
        try await Self.waitUntil { await router.subscriberCount(.error) > 0 }
        reader.cancel()
        try await Self.waitUntil { await router.subscriberCount(.error) == 0 }
        input.finish()
    }

    @Test func subscribingAfterTheSourceEndedFinishesAtOnce() async {
        let (stream, input) = Self.source()
        let router = await NotificationRouter(stream)
        input.finish()
        await router.waitUntilSourceEnds()
        let (got, failure) = await Self.drain(await router.subscribe(.update))
        #expect(got.isEmpty && failure == nil)
        #expect(await router.subscriberCount(.update) == 0)
    }

    @Test func worksOnARealConnection() async throws {
        let engine = await FakeEngine()
        let router = await NotificationRouter(engine.connection.notifications)
        let updates = await router.subscribe(.update)
        engine.send(#"{"jsonrpc":"2.0","method":"_rf/unknownThing","params":{"x":1}}"#)
        engine.send(#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s"}}"#)
        var iterator = updates.makeAsyncIterator()
        let params = try #require(try await iterator.next())
        #expect(String(decoding: try #require(params), as: UTF8.self).contains(#""sessionId":"s""#))
        // Unknown methods never reach the router; Transport keeps counting them as before.
        #expect(await router.unrouted.isEmpty)
        #expect(await engine.connection.unknownNotifications.values.reduce(0, +) == 1)
    }

    /// K8: params never go to a log, print or a kept string.
    @Test func routerSourceHasNoLogging() throws {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Sources/RFEngineKit/Connection/NotificationRouter.swift").standardized
        let source = try String(contentsOf: url, encoding: .utf8)
        for banned in ["print(", "NSLog", "os_log", "Logger", "debugPrint", "dump(", "String(decoding", "import os"] {
            #expect(!source.contains(banned), "\(banned)")
        }
    }

    private static func waitUntil(_ condition: () async -> Bool) async throws {
        for _ in 0..<2000 {
            if await condition() { return }
            try await Task.sleep(for: .milliseconds(1))
        }
        Issue.record("condition never held")
    }
}
