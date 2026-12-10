import Foundation

/// UDP datagrams (docs/PROTOCOL.md, "UDP datagrams"). Rust twin: crates/scw-proto/src/video.rs.
public enum VideoPackets {
    public static let magic: [UInt8] = [0x53, 0x57] // "SW"
    public static let version: UInt8 = 1
    public static let kindVideo: UInt8 = 0x01
    public static let kindProbe: UInt8 = 0x02
    public static let flagKeyframe: UInt8 = 0x01
    public static let maxDatagram = 1200
    public static let videoHeaderLength = 28
    public static let probeLength = 16
    public static let maxPayload = maxDatagram - videoHeaderLength

    /// Splits one encoded frame (an Annex B access unit) into datagrams.
    public static func packetize(sessionId: UInt32, frameId: UInt32, captureTsUs: UInt64, keyframe: Bool, frame: Data) -> [Data] {
        let count = max(1, (frame.count + maxPayload - 1) / maxPayload)
        precondition(count <= Int(UInt16.max), "frame too large: \(frame.count) bytes")
        var out: [Data] = []
        out.reserveCapacity(count)
        for i in 0..<count {
            let lo = frame.startIndex + i * maxPayload
            let hi = min(lo + maxPayload, frame.endIndex)
            var p = Data(capacity: videoHeaderLength + (hi - lo))
            p.append(contentsOf: magic)
            p.append(version)
            p.append(kindVideo)
            p.appendBigEndian(sessionId)
            p.appendBigEndian(frameId)
            p.appendBigEndian(UInt16(i))
            p.appendBigEndian(UInt16(count))
            p.appendBigEndian(captureTsUs)
            p.append(keyframe ? flagKeyframe : 0)
            p.append(contentsOf: [0, 0, 0])
            if hi > lo { p.append(frame[lo..<hi]) }
            out.append(p)
        }
        return out
    }

    /// Parses a probe from a client. Returns nil for anything else or anything malformed.
    public static func parseProbe(_ d: Data) -> (sessionId: UInt32, tUs: UInt64)? {
        guard d.count >= probeLength else { return nil }
        let s = d.startIndex
        guard d[s] == magic[0], d[s + 1] == magic[1], d[s + 2] == version, d[s + 3] == kindProbe else { return nil }
        return (d.readBigEndianUInt32(at: s + 4), d.readBigEndianUInt64(at: s + 8))
    }

    public static func probe(sessionId: UInt32, tUs: UInt64) -> Data {
        var p = Data(magic)
        p.append(version)
        p.append(kindProbe)
        p.appendBigEndian(sessionId)
        p.appendBigEndian(tUs)
        return p
    }
}

/// VideoToolbox outputs AVCC (each NAL unit prefixed by its length); the protocol wants Annex B
/// (each NAL unit prefixed by 00 00 00 01).
public enum AnnexB {
    public static let startCode: [UInt8] = [0, 0, 0, 1]

    /// Converts AVCC NAL units with `lengthSize`-byte big-endian lengths. Returns nil if the
    /// input is truncated.
    public static func fromAVCC(_ avcc: Data, lengthSize: Int = 4, parameterSets: [Data] = []) -> Data? {
        var out = Data(capacity: avcc.count + 4 * (parameterSets.count + 4))
        for ps in parameterSets {
            out.append(contentsOf: startCode)
            out.append(ps)
        }
        var i = avcc.startIndex
        while i < avcc.endIndex {
            guard i + lengthSize <= avcc.endIndex else { return nil }
            var len = 0
            for k in 0..<lengthSize { len = len << 8 | Int(avcc[i + k]) }
            i += lengthSize
            guard i + len <= avcc.endIndex else { return nil }
            out.append(contentsOf: startCode)
            out.append(avcc[i..<(i + len)])
            i += len
        }
        return out
    }
}
