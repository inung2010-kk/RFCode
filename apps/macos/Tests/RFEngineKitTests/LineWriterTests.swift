import Foundation
import Testing
@testable import RFEngineKit

@Suite(.timeLimit(.minutes(1))) struct LineWriterTests {
    final class Errors: @unchecked Sendable {  // written by the writer thread, read after it stops
        let lock = NSLock(); var codes: [Int32] = []
        func add(_ code: Int32) { lock.withLock { codes.append(code) } }
        var all: [Int32] { lock.withLock { codes } }
    }

    func read(_ pipe: Pipe, _ count: Int) -> Data {
        var data = Data()
        while data.count < count, let chunk = try? pipe.fileHandleForReading.read(upToCount: count - data.count), !chunk.isEmpty { data += chunk }
        return data
    }

    @Test func writesLinesInOrderBeyondThePipeBuffer() throws {
        let pipe = Pipe(), writer = LineWriter(fd: pipe.fileHandleForWriting.fileDescriptor, maxQueuedBytes: 1 << 20)
        writer.start { _ in }
        let a = Data(repeating: 0x61, count: 300_000), b = Data("b\n".utf8)
        #expect(writer.enqueue(a) && writer.enqueue(b))
        #expect(read(pipe, a.count + b.count) == a + b)
        writer.stop()
    }

    @Test func refusesPastTheCapAndAfterStop() {
        let pipe = Pipe(), writer = LineWriter(fd: pipe.fileHandleForWriting.fileDescriptor, maxQueuedBytes: 10)
        #expect(writer.enqueue(Data(count: 10)))  // not started: stays queued
        #expect(!writer.enqueue(Data(count: 1)))
        writer.stop()
        #expect(!writer.enqueue(Data()))
    }

    @Test func stopFreesAWriterStuckOnAFullPipe() async throws {
        let pipe = Pipe(), errors = Errors()
        let writer = LineWriter(fd: pipe.fileHandleForWriting.fileDescriptor, maxQueuedBytes: 1 << 20)
        writer.start { errors.add($0) }
        #expect(writer.enqueue(Data(count: 500_000)))  // nobody reads
        try await Task.sleep(for: .milliseconds(200))
        writer.stop()
        try await Task.sleep(for: .milliseconds(300))
        try pipe.fileHandleForReading.close()  // a still-running writer would now report EPIPE
        try await Task.sleep(for: .milliseconds(300))
        #expect(errors.all.isEmpty)
    }

    @Test func readerGoneReportsEPIPEOnceInsteadOfSIGPIPE() async throws {
        let pipe = Pipe(), errors = Errors()
        try pipe.fileHandleForReading.close()
        let writer = LineWriter(fd: pipe.fileHandleForWriting.fileDescriptor)
        writer.start { errors.add($0) }
        #expect(writer.enqueue(Data("x\n".utf8)) && writer.enqueue(Data("y\n".utf8)))
        try await Task.sleep(for: .milliseconds(300))
        #expect(errors.all == [EPIPE])
    }
}
