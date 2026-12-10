import Foundation

/// Where trusted clients are remembered. The app stores them in UserDefaults.
public protocol TrustStore: AnyObject {
    func isTrusted(clientId: String) -> Bool
    func trust(clientId: String, name: String)
}

public final class MemoryTrustStore: TrustStore {
    public private(set) var trusted: [String: String] = [:]
    public init() {}
    public func isTrusted(clientId: String) -> Bool { trusted[clientId] != nil }
    public func trust(clientId: String, name: String) { trusted[clientId] = name }
}

/// The PIN shown on the Mac. After `maxFailures` wrong PINs in a row it changes, so it cannot
/// be brute-forced over the 1 000 000 possibilities.
public final class PinGate {
    public static let maxFailures = 5
    public private(set) var pin: String
    private var failures = 0
    private let generate: () -> String
    /// Called after the PIN changed, so the UI can show the new one.
    public var onChange: ((String) -> Void)?

    public init(generate: @escaping () -> String = PinGate.randomPin) {
        self.generate = generate
        self.pin = generate()
    }

    public static func randomPin() -> String {
        var rng = SystemRandomNumberGenerator()
        return String(format: "%06d", Int.random(in: 0..<1_000_000, using: &rng))
    }

    public func check(_ candidate: String) -> Bool {
        if candidate == pin {
            failures = 0
            return true
        }
        failures += 1
        if failures >= Self.maxFailures { regenerate() }
        return false
    }

    public func regenerate() {
        failures = 0
        pin = generate()
        onChange?(pin)
    }
}

public struct HostPolicy: Sendable {
    public var hostName: String
    public var udpPort: UInt16
    /// Highest refresh rate the Mac can drive for the virtual display.
    public var maxRefreshHz: UInt32 = 60
    public var bitrateRangeKbps: ClosedRange<UInt32> = 1_000...150_000

    public init(hostName: String, udpPort: UInt16) {
        self.hostName = hostName
        self.udpPort = udpPort
    }
}

/// What the session asks the app to do.
public enum HostAction: Equatable, Sendable {
    case send(HostMessage)
    /// Send any queued messages, then close the TCP connection.
    case close
    /// Session accepted: remember the client, start listening for its UDP probes.
    case accepted(clientId: String, clientName: String)
    /// Create or resize the virtual display and (re)start capture. The app answers with
    /// `display_ready` or an `error`, see `displayApplied` / `displayFailed`.
    case applyDisplay(DisplayConfig)
    case forceKeyframe
    case inject(InjectEvent)
    /// Informational stats from the client.
    case clientStats(droppedFrames: UInt64, rttMs: Double)
    case ended(reason: String)
}

/// Protocol state machine of one control connection, without any I/O.
public final class HostSession {
    public enum State: Equatable { case awaitingHello, active, closed }

    public private(set) var state: State = .awaitingHello
    public let sessionId: UInt32
    public private(set) var clientName = ""
    public private(set) var displayConfig: DisplayConfig?
    private let policy: HostPolicy
    private let trust: TrustStore
    private let pinGate: PinGate
    private let input: InputTranslator
    private let clock: () -> TimeInterval

    public init(sessionId: UInt32, policy: HostPolicy, trust: TrustStore, pinGate: PinGate, input: InputTranslator,
                clock: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }) {
        precondition(sessionId != 0, "session id 0 is reserved")
        self.sessionId = sessionId
        self.policy = policy
        self.trust = trust
        self.pinGate = pinGate
        self.input = input
        self.clock = clock
    }

    public static func randomSessionId() -> UInt32 {
        var rng = SystemRandomNumberGenerator()
        return UInt32.random(in: 1...UInt32.max, using: &rng)
    }

    private func refuse(_ code: ErrorCode, _ message: String) -> [HostAction] {
        state = .closed
        return [.send(.error(code: code, message: message)), .close, .ended(reason: code.rawValue)]
    }

    public func handle(_ message: ClientMessage) -> [HostAction] {
        switch state {
        case .closed:
            return []
        case .awaitingHello:
            guard case let .hello(version, clientId, name, _, pin) = message else {
                return refuse(.badRequest, "expected hello")
            }
            guard version >= 1 else { return refuse(.versionMismatch, "unsupported protocol version \(version)") }
            if !trust.isTrusted(clientId: clientId) {
                guard let pin else { return refuse(.pinRequired, "Enter the PIN shown on the Mac") }
                guard pinGate.check(pin) else { return refuse(.pinInvalid, "Wrong PIN") }
                trust.trust(clientId: clientId, name: name)
            }
            state = .active
            clientName = name
            return [
                .send(.helloAck(protocolVersion: min(version, protocolVersion), hostName: policy.hostName,
                                sessionId: sessionId, udpPort: policy.udpPort, codecs: ["h264"])),
                .accepted(clientId: clientId, clientName: name),
            ]
        case .active:
            return handleActive(message)
        }
    }

    private func handleActive(_ message: ClientMessage) -> [HostAction] {
        switch message {
        case let .displayConfig(requested):
            if let err = requested.validationError() {
                return [.send(.error(code: .badRequest, message: err))]
            }
            var cfg = requested
            cfg.refreshHz = min(cfg.refreshHz, policy.maxRefreshHz)
            cfg.bitrateKbps = min(max(cfg.bitrateKbps, policy.bitrateRangeKbps.lowerBound), policy.bitrateRangeKbps.upperBound)
            return [.applyDisplay(cfg)]
        case .keyframeRequest:
            return [.forceKeyframe]
        case let .ping(id, t):
            return [.send(.pong(id: id, tUs: t))]
        case let .stats(_, dropped, _, rtt):
            return [.clientStats(droppedFrames: dropped, rttMs: rtt)]
        case let .bye(reason):
            return end(reason: reason)
        case .hello:
            return [.send(.error(code: .badRequest, message: "already greeted"))]
        case .unknown(let type) where type.isEmpty:
            return [.send(.error(code: .badRequest, message: "invalid message"))]
        case .unknown:
            return []
        default:
            return input.translate(message, now: clock()).map { .inject($0) }
        }
    }

    /// The app applied a display config: tell the client what it got.
    public func displayApplied(_ cfg: DisplayConfig) -> [HostAction] {
        displayConfig = cfg
        return [.send(.displayReady(width: cfg.width, height: cfg.height, scale: cfg.scale, refreshHz: cfg.refreshHz, codec: "h264"))]
    }

    public func displayFailed(_ code: ErrorCode, _ message: String) -> [HostAction] {
        [.send(.error(code: code, message: message))]
    }

    /// The connection ended (socket closed, user disconnected, app quitting).
    public func end(reason: String) -> [HostAction] {
        guard state != .closed else { return [] }
        state = .closed
        return input.releaseAll().map { .inject($0) } + [.close, .ended(reason: reason)]
    }

    /// The host hangs up on its own (menu, shutdown): say bye first.
    public func hangUp(reason: String) -> [HostAction] {
        guard state == .active else { return end(reason: reason) }
        return [.send(.bye(reason: reason))] + end(reason: reason)
    }
}
