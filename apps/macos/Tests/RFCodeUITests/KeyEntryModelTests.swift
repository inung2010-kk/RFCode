import Foundation
import Testing
import RFEngineKit
@testable import RFCodeUI

private let fakeKey = "not-a-real-key-SWIFT"

private struct Refused: Error, CustomStringConvertible {
    var description: String { "provider said: bad key \(fakeKey)" }
}

/// Records what reached the engine and what the field held at that moment.
@MainActor private final class Engine {
    var received: [String] = []
    var fieldWhileSending: [String] = []
    var failNext = false
    weak var model: KeyEntryModel?

    func sender() -> @Sendable (Redacted<String>) async throws -> String {
        { key in
            let wire = String(decoding: try JSONEncoder().encode(key), as: UTF8.self)
            return try await self.receive(wire)
        }
    }

    private func receive(_ wire: String) async throws -> String {
        received.append(wire)
        fieldWhileSending.append(model?.field ?? "<gone>")
        if failNext { failNext = false; throw Refused() }
        return "SWIFT"
    }
}

@MainActor
@Suite(.timeLimit(.minutes(1))) struct KeyEntryModelTests {
    private func make() -> (KeyEntryModel, Engine) {
        let engine = Engine()
        let model = KeyEntryModel(send: engine.sender())
        engine.model = model
        return (model, engine)
    }

    @Test func sendsOnceAndKeepsOnlyTheHint() async {
        let (model, engine) = make()
        model.field = "  \(fakeKey)\n"
        await model.submit()
        #expect(engine.received == ["\"\(fakeKey)\""])
        #expect(engine.fieldWhileSending == [""], "field must be empty before the key leaves")
        #expect(model.field.isEmpty)
        #expect(model.state == .stored(hint: "SWIFT"))
    }

    @Test func failureIsNotResentAndShowsNoErrorText() async {
        let (model, engine) = make()
        engine.failNext = true
        model.field = fakeKey
        await model.submit()
        #expect(model.state == .failed)
        #expect(!String(describing: model.state).contains(fakeKey))
        // Submitting again without typing sends nothing: no copy was kept for a retry.
        await model.submit()
        #expect(engine.received.count == 1)
        #expect(model.state == .failed)
    }

    @Test func emptyOrBlankFieldSendsNothing() async {
        let (model, engine) = make()
        model.field = " \n\t"
        await model.submit()
        #expect(engine.received.isEmpty)
        #expect(model.state == .idle)
    }

    @Test func secondSubmitWhileSendingIsIgnored() async throws {
        let gate = AsyncStream<Void>.makeStream()
        let count = Counter()
        let model = KeyEntryModel { _ in
            await count.bump()
            for await _ in gate.stream { break }
            return "SWIFT"
        }
        model.field = fakeKey
        let first = Task { await model.submit() }
        while model.state != .sending { await Task.yield() }
        model.field = fakeKey
        let second = Task { await model.submit() }  // typed again while the first is in flight
        try await Task.sleep(for: .milliseconds(100))  // a wrong second send would have counted by now
        gate.continuation.finish()  // releases every waiting send, so a wrong second send ends too
        await second.value
        await first.value
        #expect(await count.value == 1)
        #expect(model.state == .stored(hint: "SWIFT"))
    }

    @Test func descriptionsAndMirrorHideTheField() {
        let (model, _) = make()
        model.field = fakeKey
        var dumped = ""
        dump(model, to: &dumped)
        for text in [String(describing: model), String(reflecting: model), dumped,
                     String(describing: Redacted(fakeKey)), "\(Redacted(fakeKey))"] {
            #expect(!text.contains(fakeKey), "\(text)")
        }
        #expect(Mirror(reflecting: model).children.isEmpty)
    }
}

private actor Counter {
    private(set) var value = 0
    func bump() { value += 1 }
}
