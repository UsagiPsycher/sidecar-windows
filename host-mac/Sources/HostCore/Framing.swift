import Foundation

/// Control channel framing: u32 big-endian length, then that many bytes of JSON.
public enum Framing {
    public static let maxMessageLength = 1 << 20

    public enum FramingError: Error, Equatable {
        case badLength(Int)
    }

    public static func encode<T: Encodable>(_ message: T) throws -> Data {
        let body = try JSONEncoder().encode(message)
        var out = Data(capacity: 4 + body.count)
        out.appendBigEndian(UInt32(body.count))
        out.append(body)
        return out
    }
}

/// Splits a TCP byte stream into message bodies.
public struct FrameReader {
    private var buffer = Data()

    public init() {}

    public mutating func push(_ data: Data) {
        buffer.append(data)
    }

    /// The next complete body, or nil if more bytes are needed. Throws on an invalid length:
    /// the connection must then be closed.
    public mutating func nextBody() throws -> Data? {
        guard buffer.count >= 4 else { return nil }
        let start = buffer.startIndex
        let len = Int(buffer.readBigEndianUInt32(at: start))
        guard len > 0, len <= Framing.maxMessageLength else { throw Framing.FramingError.badLength(len) }
        guard buffer.count >= 4 + len else { return nil }
        let body = buffer.subdata(in: (start + 4)..<(start + 4 + len))
        buffer.removeSubrange(start..<(start + 4 + len))
        return body
    }

    /// Next decoded client message. Bodies that are not valid JSON objects come back as
    /// `.unknown(type: "")` so the caller can answer `bad_request` and carry on.
    public mutating func nextClientMessage() throws -> ClientMessage? {
        guard let body = try nextBody() else { return nil }
        return (try? JSONDecoder().decode(ClientMessage.self, from: body)) ?? .unknown(type: "")
    }
}

extension Data {
    mutating func appendBigEndian(_ v: UInt16) {
        append(UInt8(v >> 8))
        append(UInt8(v & 0xFF))
    }

    mutating func appendBigEndian(_ v: UInt32) {
        for shift in stride(from: 24, through: 0, by: -8) { append(UInt8((v >> UInt32(shift)) & 0xFF)) }
    }

    mutating func appendBigEndian(_ v: UInt64) {
        for shift in stride(from: 56, through: 0, by: -8) { append(UInt8((v >> UInt64(shift)) & 0xFF)) }
    }

    func readBigEndianUInt16(at i: Index) -> UInt16 {
        UInt16(self[i]) << 8 | UInt16(self[i + 1])
    }

    func readBigEndianUInt32(at i: Index) -> UInt32 {
        (0..<4).reduce(UInt32(0)) { $0 << 8 | UInt32(self[i + $1]) }
    }

    func readBigEndianUInt64(at i: Index) -> UInt64 {
        (0..<8).reduce(UInt64(0)) { $0 << 8 | UInt64(self[i + $1]) }
    }
}
