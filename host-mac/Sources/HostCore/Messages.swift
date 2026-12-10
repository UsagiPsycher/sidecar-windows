import Foundation

// Control channel messages. Wire format: docs/PROTOCOL.md. Rust twin: crates/scw-proto/src/control.rs.

public let protocolVersion: UInt32 = 1
public let serviceType = "_scw._tcp"
public let defaultControlPort: UInt16 = 47800
public let defaultVideoPort: UInt16 = 47801

public enum MouseButton: String, Codable, Equatable, Sendable {
    case left, right, middle, back, forward
}

public enum ScrollUnit: String, Codable, Equatable, Sendable {
    case pixel, line
}

public struct DisplayConfig: Equatable, Sendable {
    public var width: UInt32
    public var height: UInt32
    public var scale: UInt32
    public var refreshHz: UInt32
    public var bitrateKbps: UInt32

    public init(width: UInt32, height: UInt32, scale: UInt32, refreshHz: UInt32, bitrateKbps: UInt32) {
        self.width = width
        self.height = height
        self.scale = scale
        self.refreshHz = refreshHz
        self.bitrateKbps = bitrateKbps
    }

    public static let widthRange: ClosedRange<UInt32> = 640...7680
    public static let heightRange: ClosedRange<UInt32> = 480...4320

    /// Checks the ranges from PROTOCOL.md. Returns an error message, or nil when valid.
    public func validationError() -> String? {
        if !Self.widthRange.contains(width) || width % 2 != 0 { return "width \(width) out of range or odd" }
        if !Self.heightRange.contains(height) || height % 2 != 0 { return "height \(height) out of range or odd" }
        if scale != 1 && scale != 2 { return "scale \(scale) must be 1 or 2" }
        if ![30, 60, 120].contains(refreshHz) { return "refresh_hz \(refreshHz) must be 30, 60 or 120" }
        return nil
    }
}

public enum ClientMessage: Equatable, Sendable {
    case hello(protocolVersion: UInt32, clientId: String, clientName: String, appVersion: String, pin: String?)
    case displayConfig(DisplayConfig)
    case keyframeRequest
    case mouseMove(x: Double, y: Double)
    case mouseButton(button: MouseButton, down: Bool, x: Double, y: Double)
    case scroll(dx: Double, dy: Double, unit: ScrollUnit)
    case key(code: UInt16, down: Bool)
    case releaseAll
    case ping(id: UInt32, tUs: UInt64)
    case stats(receivedFrames: UInt64, droppedFrames: UInt64, decodeMs: Double, rttMs: Double)
    case bye(reason: String)
    /// A type this version does not know. Receivers ignore it.
    case unknown(type: String)
}

public enum ErrorCode: String, Codable, Equatable, Sendable {
    case versionMismatch = "version_mismatch"
    case pinRequired = "pin_required"
    case pinInvalid = "pin_invalid"
    case busy
    case badRequest = "bad_request"
    case displayFailed = "display_failed"
    case captureDenied = "capture_denied"
    case `internal`

    public init(from decoder: Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        self = ErrorCode(rawValue: raw) ?? .internal
    }

    /// Errors after which the host closes the connection.
    public var isFatal: Bool {
        switch self {
        case .versionMismatch, .pinRequired, .pinInvalid, .busy: return true
        default: return false
        }
    }
}

public enum HostMessage: Equatable, Sendable {
    case helloAck(protocolVersion: UInt32, hostName: String, sessionId: UInt32, udpPort: UInt16, codecs: [String])
    case error(code: ErrorCode, message: String)
    case displayReady(width: UInt32, height: UInt32, scale: UInt32, refreshHz: UInt32, codec: String)
    case pong(id: UInt32, tUs: UInt64)
    case bye(reason: String)
    case unknown(type: String)
}

// MARK: - JSON coding

private enum Key: String, CodingKey {
    case type
    case `protocol`, clientId = "client_id", clientName = "client_name", appVersion = "app_version", pin
    case width, height, scale, refreshHz = "refresh_hz", bitrateKbps = "bitrate_kbps"
    case x, y, button, down, dx, dy, unit, code, id, tUs = "t_us"
    case receivedFrames = "received_frames", droppedFrames = "dropped_frames", decodeMs = "decode_ms", rttMs = "rtt_ms"
    case reason
    case hostName = "host_name", sessionId = "session_id", udpPort = "udp_port", codecs, message, codec
}

extension ClientMessage: Codable {
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        let type = try c.decode(String.self, forKey: .type)
        switch type {
        case "hello":
            self = .hello(
                protocolVersion: try c.decode(UInt32.self, forKey: .protocol),
                clientId: try c.decode(String.self, forKey: .clientId),
                clientName: try c.decode(String.self, forKey: .clientName),
                appVersion: try c.decode(String.self, forKey: .appVersion),
                pin: try c.decodeIfPresent(String.self, forKey: .pin))
        case "display_config":
            self = .displayConfig(DisplayConfig(
                width: try c.decode(UInt32.self, forKey: .width),
                height: try c.decode(UInt32.self, forKey: .height),
                scale: try c.decode(UInt32.self, forKey: .scale),
                refreshHz: try c.decode(UInt32.self, forKey: .refreshHz),
                bitrateKbps: try c.decode(UInt32.self, forKey: .bitrateKbps)))
        case "keyframe_request":
            self = .keyframeRequest
        case "mouse_move":
            self = .mouseMove(x: try c.decode(Double.self, forKey: .x), y: try c.decode(Double.self, forKey: .y))
        case "mouse_button":
            self = .mouseButton(
                button: try c.decode(MouseButton.self, forKey: .button),
                down: try c.decode(Bool.self, forKey: .down),
                x: try c.decode(Double.self, forKey: .x),
                y: try c.decode(Double.self, forKey: .y))
        case "scroll":
            self = .scroll(
                dx: try c.decode(Double.self, forKey: .dx),
                dy: try c.decode(Double.self, forKey: .dy),
                unit: try c.decode(ScrollUnit.self, forKey: .unit))
        case "key":
            self = .key(code: try c.decode(UInt16.self, forKey: .code), down: try c.decode(Bool.self, forKey: .down))
        case "release_all":
            self = .releaseAll
        case "ping":
            self = .ping(id: try c.decode(UInt32.self, forKey: .id), tUs: try c.decode(UInt64.self, forKey: .tUs))
        case "stats":
            self = .stats(
                receivedFrames: try c.decode(UInt64.self, forKey: .receivedFrames),
                droppedFrames: try c.decode(UInt64.self, forKey: .droppedFrames),
                decodeMs: try c.decode(Double.self, forKey: .decodeMs),
                rttMs: try c.decode(Double.self, forKey: .rttMs))
        case "bye":
            self = .bye(reason: try c.decode(String.self, forKey: .reason))
        default:
            self = .unknown(type: type)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Key.self)
        switch self {
        case let .hello(v, id, name, version, pin):
            try c.encode("hello", forKey: .type)
            try c.encode(v, forKey: .protocol)
            try c.encode(id, forKey: .clientId)
            try c.encode(name, forKey: .clientName)
            try c.encode(version, forKey: .appVersion)
            try c.encodeIfPresent(pin, forKey: .pin)
        case let .displayConfig(d):
            try c.encode("display_config", forKey: .type)
            try c.encode(d.width, forKey: .width)
            try c.encode(d.height, forKey: .height)
            try c.encode(d.scale, forKey: .scale)
            try c.encode(d.refreshHz, forKey: .refreshHz)
            try c.encode(d.bitrateKbps, forKey: .bitrateKbps)
        case .keyframeRequest:
            try c.encode("keyframe_request", forKey: .type)
        case let .mouseMove(x, y):
            try c.encode("mouse_move", forKey: .type)
            try c.encode(x, forKey: .x)
            try c.encode(y, forKey: .y)
        case let .mouseButton(b, down, x, y):
            try c.encode("mouse_button", forKey: .type)
            try c.encode(b, forKey: .button)
            try c.encode(down, forKey: .down)
            try c.encode(x, forKey: .x)
            try c.encode(y, forKey: .y)
        case let .scroll(dx, dy, unit):
            try c.encode("scroll", forKey: .type)
            try c.encode(dx, forKey: .dx)
            try c.encode(dy, forKey: .dy)
            try c.encode(unit, forKey: .unit)
        case let .key(code, down):
            try c.encode("key", forKey: .type)
            try c.encode(code, forKey: .code)
            try c.encode(down, forKey: .down)
        case .releaseAll:
            try c.encode("release_all", forKey: .type)
        case let .ping(id, t):
            try c.encode("ping", forKey: .type)
            try c.encode(id, forKey: .id)
            try c.encode(t, forKey: .tUs)
        case let .stats(r, d, dec, rtt):
            try c.encode("stats", forKey: .type)
            try c.encode(r, forKey: .receivedFrames)
            try c.encode(d, forKey: .droppedFrames)
            try c.encode(dec, forKey: .decodeMs)
            try c.encode(rtt, forKey: .rttMs)
        case let .bye(reason):
            try c.encode("bye", forKey: .type)
            try c.encode(reason, forKey: .reason)
        case let .unknown(type):
            try c.encode(type, forKey: .type)
        }
    }
}

extension HostMessage: Codable {
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        let type = try c.decode(String.self, forKey: .type)
        switch type {
        case "hello_ack":
            self = .helloAck(
                protocolVersion: try c.decode(UInt32.self, forKey: .protocol),
                hostName: try c.decode(String.self, forKey: .hostName),
                sessionId: try c.decode(UInt32.self, forKey: .sessionId),
                udpPort: try c.decode(UInt16.self, forKey: .udpPort),
                codecs: try c.decode([String].self, forKey: .codecs))
        case "error":
            self = .error(code: try c.decode(ErrorCode.self, forKey: .code), message: try c.decode(String.self, forKey: .message))
        case "display_ready":
            self = .displayReady(
                width: try c.decode(UInt32.self, forKey: .width),
                height: try c.decode(UInt32.self, forKey: .height),
                scale: try c.decode(UInt32.self, forKey: .scale),
                refreshHz: try c.decode(UInt32.self, forKey: .refreshHz),
                codec: try c.decode(String.self, forKey: .codec))
        case "pong":
            self = .pong(id: try c.decode(UInt32.self, forKey: .id), tUs: try c.decode(UInt64.self, forKey: .tUs))
        case "bye":
            self = .bye(reason: try c.decode(String.self, forKey: .reason))
        default:
            self = .unknown(type: type)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Key.self)
        switch self {
        case let .helloAck(v, name, sid, port, codecs):
            try c.encode("hello_ack", forKey: .type)
            try c.encode(v, forKey: .protocol)
            try c.encode(name, forKey: .hostName)
            try c.encode(sid, forKey: .sessionId)
            try c.encode(port, forKey: .udpPort)
            try c.encode(codecs, forKey: .codecs)
        case let .error(code, message):
            try c.encode("error", forKey: .type)
            try c.encode(code, forKey: .code)
            try c.encode(message, forKey: .message)
        case let .displayReady(w, h, s, r, codec):
            try c.encode("display_ready", forKey: .type)
            try c.encode(w, forKey: .width)
            try c.encode(h, forKey: .height)
            try c.encode(s, forKey: .scale)
            try c.encode(r, forKey: .refreshHz)
            try c.encode(codec, forKey: .codec)
        case let .pong(id, t):
            try c.encode("pong", forKey: .type)
            try c.encode(id, forKey: .id)
            try c.encode(t, forKey: .tUs)
        case let .bye(reason):
            try c.encode("bye", forKey: .type)
            try c.encode(reason, forKey: .reason)
        case let .unknown(type):
            try c.encode(type, forKey: .type)
        }
    }
}
