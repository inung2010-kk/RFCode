/// Holds a secret (a key on its way to `_rf/connectKey`). Printing, interpolation, `dump` and
/// `Mirror` show "<redacted>"; only encoding onto the wire reveals the value.
package struct Redacted<Value: Encodable & Sendable>: Encodable, Sendable,
    CustomStringConvertible, CustomDebugStringConvertible, CustomReflectable {
    private let value: Value

    package init(_ value: Value) { self.value = value }

    package var description: String { "<redacted>" }
    package var debugDescription: String { "<redacted>" }
    package var customMirror: Mirror { Mirror(self, children: [], displayStyle: .struct) }

    package func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(value)
    }
}
