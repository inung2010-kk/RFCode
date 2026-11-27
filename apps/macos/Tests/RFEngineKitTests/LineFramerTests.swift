import Foundation
import Testing
@testable import RFEngineKit

@Suite(.timeLimit(.minutes(1)))  // a hung read fails the test instead of the CI job
struct LineFramerTests {
    func lines(_ chunks: [String], max: Int = 16) throws -> [String] {
        var framer = LineFramer(maxLineBytes: max)
        return try chunks.flatMap { try framer.append(Array($0.utf8)) }.map { String(decoding: $0, as: UTF8.self) }
    }

    @Test func splitsAcrossChunksAndInsideOne() throws {
        #expect(try lines(["ab", "c\nde\nf", "\n"]) == ["abc", "de", "f"])
    }

    @Test func dropsCRAndEmptyLines() throws {
        #expect(try lines(["a\r\n\n\r\nb\n"]) == ["a", "b"])
    }

    @Test func multibyteSplitAtChunkBoundary() throws {
        let bytes = Array("한\n".utf8)
        var framer = LineFramer(maxLineBytes: 16)
        #expect(try framer.append(bytes[..<1]).isEmpty)
        #expect(try framer.append(bytes[1...]) == [Data("한".utf8)])
    }

    @Test func exactLimitPassesOneMoreFails() throws {
        #expect(try lines([String(repeating: "x", count: 16) + "\n"]).count == 1)
        #expect(throws: LineFramer.LineTooLong.self) { try lines([String(repeating: "x", count: 17) + "\n"]) }
        #expect(throws: LineFramer.LineTooLong.self) { try lines([String(repeating: "x", count: 10), "xxxxxxx\n"]) }
    }

    @Test func unfinishedLineFailsWithoutWaitingForNewline() throws {
        var framer = LineFramer(maxLineBytes: 16)
        _ = try framer.append(Array(repeating: 0x78, count: 16))
        #expect(throws: LineFramer.LineTooLong.self) { try framer.append([0x78]) }
    }
}

@Suite(.timeLimit(.minutes(1)))  // a hung read fails the test instead of the CI job
struct EnvelopeTests {
    func decode(_ text: String) throws -> JSONRPCMessage { try JSONRPCMessage(decoding: Data(text.utf8)) }

    @Test func kinds() throws {
        #expect(try decode(#"{"jsonrpc":"2.0","id":3,"result":{"a":1}}"#) == .response(id: 3, result: Data(#"{"a":1}"#.utf8)))
        #expect(try decode(#"{"jsonrpc":"2.0","id":"x","result":1}"#) == .response(id: nil, result: Data("1".utf8)))
        #expect(try decode(#"{"jsonrpc":"2.0","id":4,"error":{"code":-32000,"message":"m"}}"#) == .error(id: 4, code: -32000, message: "m"))
        #expect(try decode(#"{"jsonrpc":"2.0","method":"n"}"#) == .notification(method: "n", params: nil))
        #expect(try decode(#"{"jsonrpc":"2.0","id":"r","method":"m","params":[]}"#) == .request(id: .string("r"), method: "m", params: Data("[]".utf8)))
    }

    @Test(arguments: [#"not json"#, #"[1]"#, #"{"id":1,"result":1}"#, #"{"jsonrpc":"1.0","id":1,"result":1}"#,
                      #"{"jsonrpc":"2.0","id":1}"#, #"{"jsonrpc":"2.0","id":true,"method":"m"}"#,
                      #"{"jsonrpc":"2.0","id":1.5,"method":"m"}"#])
    func malformed(_ text: String) {
        #expect(throws: JSONRPCMessage.Malformed.self) { try decode(text) }
    }

    @Test func outgoingLineHasExactlyOneNewline() throws {
        let line = try JSONRPCMessage.line(RequestEnvelope(id: 1, method: "m", params: ["t": "a\nb\n"]))
        #expect(line.filter { $0 == 0x0A }.count == 1 && line.last == 0x0A)
    }

    @Test func redactedHidesValueEverywhereButTheWire() throws {
        let key = Redacted("not-a-real-key-123")
        #expect("\(key)" == "<redacted>" && String(reflecting: key) == "<redacted>")
        var dumped = ""
        dump(["k": key], to: &dumped)
        #expect(!dumped.contains("not-a-real-key"))
        #expect(String(decoding: try JSONEncoder().encode(["k": key]), as: UTF8.self) == #"{"k":"not-a-real-key-123"}"#)
    }

    @Test func methodListsAreClosed() {
        #expect(OutgoingMethod.allCases.count == 13 && IncomingMethod.allCases == [.requestPermission])
        #expect(OutgoingMethod.prompt.defaultTimeout == nil && OutgoingMethod.initialize.defaultTimeout == .seconds(10))
    }
}
