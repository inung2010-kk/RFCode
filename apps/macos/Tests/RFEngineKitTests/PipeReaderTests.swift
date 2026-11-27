import Foundation
import Testing
@testable import RFEngineKit

@Suite(.timeLimit(.minutes(1)))  // a hung read fails the test instead of the CI job
struct PipeReaderTests {
    /// With a 2-line budget and nothing released, the reader hands out 2 lines and then stops reading.
    @Test func backPressureStopsReadingUntilReleased() async throws {
        let pipe = Pipe()
        let reader = PipeReader(fd: pipe.fileHandleForReading.fileDescriptor, maxQueuedLines: 2)
        let lines = reader.lines()
        pipe.fileHandleForWriting.write(Data("a\nb\nc\nd\n".utf8))
        try pipe.fileHandleForWriting.close()
        let seen = Mutex2<[String]>([])
        let consumer = Task {
            for try await line in lines { seen.update { $0.append(String(decoding: line, as: UTF8.self)) } }
        }
        try await Task.sleep(for: .milliseconds(100))
        #expect(seen.value == ["a", "b"])
        for _ in 0..<4 { reader.release(1) }
        try await consumer.value
        #expect(seen.value == ["a", "b", "c", "d"])
    }

    @Test func overlongLineEndsTheStreamWithLineTooLong() async throws {
        let pipe = Pipe()
        let lines = PipeReader(fd: pipe.fileHandleForReading.fileDescriptor, maxLineBytes: 4).lines()
        pipe.fileHandleForWriting.write(Data("12345".utf8))
        try pipe.fileHandleForWriting.close()  // EOF: a missing limit check ends the test, not hangs it
        await #expect(throws: LineFramer.LineTooLong.self) { for try await _ in lines {} }
    }
}

final class Mutex2<Value: Sendable>: @unchecked Sendable {  // NSLock-guarded; Mutex needs macOS 15
    private let lock = NSLock()
    private var stored: Value
    init(_ value: Value) { stored = value }
    var value: Value { lock.withLock { stored } }
    func update(_ change: (inout Value) -> Void) { lock.withLock { change(&stored) } }
}
