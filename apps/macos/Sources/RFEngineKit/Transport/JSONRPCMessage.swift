import Foundation

/// JSON-RPC 2.0 envelopes only — no ACP types (S3). Payloads stay raw JSON `Data`.
package enum JSONRPCID: Hashable, Sendable, Encodable {
    case int(Int), string(String)

    package func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .int(let value): try container.encode(value)
        case .string(let value): try container.encode(value)
        }
    }
}

package enum JSONRPCMessage: Equatable, Sendable {
    /// `id` is nil when it is not an integer (we only send integer ids): such a response is dropped.
    case response(id: Int?, result: Data)
    case error(id: Int?, code: Int, message: String)
    case notification(method: String, params: Data?)
    case request(id: JSONRPCID, method: String, params: Data?)

    package struct Malformed: Error {}

    /// Payloads are re-serialised from the parsed object: same JSON values, key order may differ.
    package init(decoding line: Data) throws(Malformed) {
        guard let object = try? JSONSerialization.jsonObject(with: line) as? [String: Any],
              object["jsonrpc"] as? String == "2.0" else { throw Malformed() }
        let params = try object["params"].map { value throws(Malformed) in try Self.raw(value) }
        if let method = object["method"] as? String {
            guard let rawID = object["id"] else { self = .notification(method: method, params: params); return }
            if let id = Self.integer(rawID) { self = .request(id: .int(id), method: method, params: params) }
            else if let id = rawID as? String { self = .request(id: .string(id), method: method, params: params) }
            else { throw Malformed() }
        } else if let result = object["result"] {
            self = .response(id: object["id"].flatMap(Self.integer), result: try Self.raw(result))
        } else if let error = object["error"] as? [String: Any], let code = error["code"].flatMap(Self.integer) {
            self = .error(id: object["id"].flatMap(Self.integer), code: code, message: error["message"] as? String ?? "")
        } else {
            throw Malformed()
        }
    }

    private static func integer(_ value: Any) -> Int? {
        guard let number = value as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID(),
              !CFNumberIsFloatType(number) else { return nil }
        return number.intValue
    }

    private static func raw(_ value: Any) throws(Malformed) -> Data {
        guard let data = try? JSONSerialization.data(withJSONObject: value, options: [.fragmentsAllowed, .withoutEscapingSlashes])
        else { throw Malformed() }
        return data
    }

    /// One line: compact JSON + 0x0A. JSONEncoder escapes newlines inside strings, so the only 0x0A
    /// is the terminator (checked, not assumed).
    package static func line(_ envelope: some Encodable) throws -> Data {
        var data = try JSONEncoder().encode(envelope)
        guard !data.contains(0x0A) else { throw EncodingError.invalidValue(envelope, .init(codingPath: [], debugDescription: "newline")) }
        data.append(0x0A)
        return data
    }
}

package struct RequestEnvelope<Params: Encodable>: Encodable {
    let jsonrpc = "2.0"
    let id: Int?
    let method: String
    let params: Params
}

package struct ResponseEnvelope<Result: Encodable>: Encodable {
    let jsonrpc = "2.0"
    let id: JSONRPCID
    let result: Result
}

package struct ErrorEnvelope: Encodable {
    struct Body: Encodable { let code: Int, message: String }
    let jsonrpc = "2.0"
    let id: JSONRPCID
    let error: Body
}
