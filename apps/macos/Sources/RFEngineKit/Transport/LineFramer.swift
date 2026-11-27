import Foundation

/// Splits a byte stream at 0x0A. Drops one trailing \r and empty lines. The limit counts every byte
/// before the 0x0A and also applies to an unfinished line: it fails as soon as the buffer passes the
/// limit, without waiting for the line to end.
package struct LineFramer: Sendable {
    package struct LineTooLong: Error, Equatable {}

    package let maxLineBytes: Int
    private var partial: [UInt8] = []

    package init(maxLineBytes: Int = Limits.maxLineBytes) {
        self.maxLineBytes = maxLineBytes
    }

    package mutating func append(_ chunk: some Collection<UInt8>) throws(LineTooLong) -> [Data] {
        var lines: [Data] = []
        var rest = ArraySlice(chunk)
        while let newline = rest.firstIndex(of: 0x0A) {
            guard partial.count + (newline - rest.startIndex) <= maxLineBytes else { throw LineTooLong() }
            var line = partial + rest[..<newline]
            partial.removeAll(keepingCapacity: true)
            if line.last == 0x0D { line.removeLast() }
            if !line.isEmpty { lines.append(Data(line)) }
            rest = rest[(newline + 1)...]
        }
        guard partial.count + rest.count <= maxLineBytes else { throw LineTooLong() }
        partial += rest
        return lines
    }
}
