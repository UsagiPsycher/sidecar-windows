import AppKit
import CoreMedia
import Foundation
import HostCore
import Network
import SystemConfiguration

/// Trusted clients, persisted in UserDefaults: client id → client name.
final class DefaultsTrustStore: TrustStore {
    private let key = "trustedClients"
    var all: [String: String] { UserDefaults.standard.dictionary(forKey: key) as? [String: String] ?? [:] }
    func isTrusted(clientId: String) -> Bool { all[clientId] != nil }
    func trust(clientId: String, name: String) {
        var d = all
        d[clientId] = name
        UserDefaults.standard.set(d, forKey: key)
    }
    func forget(clientId: String) {
        var d = all
        d.removeValue(forKey: clientId)
        UserDefaults.standard.set(d, forKey: key)
    }
}

/// Glue between the network, the session state machine and the macOS pieces.
///
/// Threading: everything below "queue state" is only touched on `queue`. The virtual display
/// and the display layout are only touched on the main thread (CoreGraphics display
/// configuration wants it). Capture setup is async and hops between the two.
final class HostController {
    let queue = DispatchQueue(label: "scw.host", qos: .userInteractive)
    private let model: HostModel
    private let server: HostServer
    let trust = DefaultsTrustStore()
    let pinGate = PinGate()
    private let injector = InputInjector()
    private let hostId: String

    // Main-thread state
    private var display: VirtualDisplay?
    private var savedLayout: [CGDirectDisplayID: CGPoint] = [:]

    // Queue state
    private var connection: ControlConnection?
    private var rejecting: [ObjectIdentifier: ControlConnection] = [:]
    private var session: HostSession?
    private var translator: InputTranslator?
    private var displayBounds: Rect?
    private var video: NWConnection?
    private var capturer: ScreenCapturer?
    private var encoder: H264Encoder?
    private var frameId = UInt32.random(in: 0...UInt32.max)
    private var encodedFrames = 0
    private var lastFrame: CVPixelBuffer?
    private var applying = false
    private var pendingConfig: DisplayConfig?

    init(model: HostModel) {
        self.model = model
        self.server = HostServer(queue: queue)
        if let id = UserDefaults.standard.string(forKey: "hostId") {
            hostId = id
        } else {
            hostId = UUID().uuidString
            UserDefaults.standard.set(hostId, forKey: "hostId")
        }
        pinGate.onChange = { pin in DispatchQueue.main.async { model.pin = pin } }
    }

    private var hostName: String {
        (SCDynamicStoreCopyComputerName(nil, nil) as String?) ?? "Mac"
    }

    private func ui(_ change: @escaping (HostModel) -> Void) {
        DispatchQueue.main.async { change(self.model) }
    }

    // MARK: Lifecycle (called from the main thread)

    func start() {
        model.pin = pinGate.pin
        queue.async {
            self.server.onConnection = { [weak self] c in self?.accept(c) }
            self.server.onProbe = { [weak self] sid, flow in self?.probe(sid, flow) }
            self.server.onStateChange = { [weak self] s in self?.ui { $0.networkState = s } }
            self.server.start(serviceName: nil, hostId: self.hostId) // nil: Bonjour uses the computer name
        }
        refreshPermissions()
    }

    func stop() {
        queue.sync {
            if let s = session { perform(s.hangUp(reason: "shutdown")) }
            server.stop()
        }
    }

    func setAcceptingConnections(_ on: Bool) {
        queue.async {
            if on {
                self.server.start(serviceName: nil, hostId: self.hostId)
            } else {
                if let s = self.session { self.perform(s.hangUp(reason: "user")) }
                self.server.stop()
            }
        }
    }

    func disconnect() {
        queue.async { if let s = self.session { self.perform(s.hangUp(reason: "user")) } }
    }

    func newPin() {
        queue.async { self.pinGate.regenerate() }
    }

    func forget(clientId: String) {
        trust.forget(clientId: clientId)
        model.trusted = trust.all
    }

    func setMainDisplay(_ on: Bool) {
        guard let display else { return }
        if on {
            savedLayout = display.makeMain()
        } else {
            VirtualDisplay.restore(savedLayout)
            savedLayout = [:]
        }
        let bounds = display.bounds
        queue.async { self.updateBounds(bounds) }
    }

    func refreshPermissions() {
        model.screenRecordingAllowed = Permissions.screenRecording
        model.accessibilityAllowed = Permissions.accessibility
        model.trusted = trust.all
    }

    // MARK: Connections (queue)

    private func updateBounds(_ b: Rect) {
        displayBounds = b
        translator?.displayBounds = b
    }

    private func accept(_ c: ControlConnection) {
        if session != nil {
            // One client at a time: answer the newcomer's hello with `busy`.
            let key = ObjectIdentifier(c)
            rejecting[key] = c
            c.onMessage = { [weak c] _ in
                c?.send(.error(code: .busy, message: "Another PC is connected"))
                c?.close()
            }
            c.onClosed = { [weak self] _ in self?.rejecting.removeValue(forKey: key) }
            c.start()
            return
        }
        let translator = InputTranslator(displayBounds: Rect(x: 0, y: 0, width: 1, height: 1),
                                         doubleClickInterval: NSEvent.doubleClickInterval)
        let policy = HostPolicy(hostName: hostName, udpPort: server.videoPort)
        let s = HostSession(sessionId: HostSession.randomSessionId(), policy: policy, trust: trust, pinGate: pinGate, input: translator)
        session = s
        connection = c
        self.translator = translator
        c.onMessage = { [weak self, weak s] msg in
            guard let self, let s, s === self.session else { return }
            self.perform(s.handle(msg))
        }
        c.onClosed = { [weak self, weak s] reason in
            guard let self, let s, s === self.session else { return }
            self.perform(s.end(reason: reason))
        }
        c.start()
    }

    private func probe(_ sessionId: UInt32, _ flow: NWConnection) {
        guard let s = session, s.state == .active, s.sessionId == sessionId else { return }
        video = flow
    }

    private func perform(_ actions: [HostAction]) {
        for action in actions {
            switch action {
            case .send(let m):
                connection?.send(m)
            case .close:
                connection?.close()
            case let .accepted(_, clientName):
                ui {
                    $0.clientName = clientName
                    $0.lastEndReason = nil
                }
                DispatchQueue.main.async { self.refreshPermissions() }
            case .applyDisplay(let cfg):
                requestDisplay(cfg)
            case .forceKeyframe:
                forceKeyframe()
            case .inject(let e):
                if displayBounds != nil { injector.post(e) }
            case let .clientStats(dropped, rtt):
                ui {
                    $0.droppedFrames = dropped
                    $0.rttMs = rtt
                }
            case .ended(let reason):
                teardown(reason: reason)
            }
        }
    }

    // MARK: Display, capture, encoding

    /// Resizes arrive in bursts while the user drags the window edge: apply one at a time and
    /// keep only the latest pending request.
    private func requestDisplay(_ cfg: DisplayConfig) {
        guard let s = session else { return }
        if applying {
            pendingConfig = cfg
            return
        }
        applying = true
        let existing = capturer
        Task { await self.applyDisplay(cfg, session: s, capturer: existing) }
    }

    /// Runs off the queue; results are applied back on it.
    private func applyDisplay(_ requested: DisplayConfig, session s: HostSession, capturer existing: ScreenCapturer?) async {
        /// `discard` runs instead of `apply` when the session ended in the meantime.
        func finish(_ actions: [HostAction], apply: (() -> Void)? = nil, discard: (() -> Void)? = nil) {
            queue.async {
                guard s === self.session else {
                    self.applying = false
                    discard?()
                    return
                }
                apply?()
                self.perform(actions)
                self.applying = false
                if let next = self.pendingConfig {
                    self.pendingConfig = nil
                    self.requestDisplay(next)
                }
            }
        }

        guard Permissions.screenRecording else {
            await MainActor.run {
                Permissions.requestScreenRecording()
                self.refreshPermissions()
            }
            return finish(s.displayFailed(.captureDenied, "Allow Screen Recording for this app on the Mac"))
        }

        let result: (cfg: DisplayConfig, id: CGDirectDisplayID, bounds: Rect)? = await MainActor.run {
            if self.display == nil {
                self.display = VirtualDisplay(name: "Sidecar Windows")
                self.display?.onTerminated = { [weak self] in
                    self?.queue.async {
                        if let s = self?.session { self?.perform(s.hangUp(reason: "display_removed")) }
                    }
                }
            }
            guard let d = self.display, let cfg = d.apply(requested) else { return nil }
            return (cfg, d.displayID, d.bounds)
        }
        guard let result else {
            return finish(s.displayFailed(.displayFailed, "The virtual display could not be set to \(requested.width)×\(requested.height)"))
        }
        let cfg = result.cfg

        guard let encoder = H264Encoder(width: Int(cfg.width), height: Int(cfg.height), fps: Int(cfg.refreshHz), bitrateKbps: Int(cfg.bitrateKbps)) else {
            return finish(s.displayFailed(.internal, "The H.264 encoder could not start"))
        }
        encoder.onEncoded = { [weak self] data, key, ts in self?.queue.async { self?.send(data, keyframe: key, captureTsUs: ts) } }

        var capturer = existing
        do {
            if let capturer {
                try await capturer.update(width: Int(cfg.width), height: Int(cfg.height), fps: Int(cfg.refreshHz))
            } else {
                let c = ScreenCapturer()
                c.onFrame = { [weak self] buffer, pts in self?.queue.async { self?.encode(buffer, pts) } }
                c.onStopped = { [weak self] error in
                    self?.queue.async {
                        guard let self, let s = self.session else { return }
                        self.perform(s.displayFailed(.internal, "Capture stopped: \(error?.localizedDescription ?? "unknown error")"))
                    }
                }
                try await c.start(displayID: result.id, width: Int(cfg.width), height: Int(cfg.height), fps: Int(cfg.refreshHz))
                capturer = c
            }
        } catch {
            return finish(s.displayFailed(.captureDenied, "Screen capture failed: \(error.localizedDescription)"))
        }

        ui { $0.displayDescription = "\(cfg.width)×\(cfg.height)\(cfg.scale == 2 ? " HiDPI" : "") · \(cfg.refreshHz) Hz" }
        finish(s.displayApplied(cfg), apply: {
            self.capturer = capturer
            self.encoder = encoder
            self.lastFrame = nil
            self.updateBounds(result.bounds)
        }, discard: {
            // The session ended while capture was starting: do not leave it running.
            if let capturer, capturer !== existing { Task { await capturer.stop() } }
        })
    }

    private func encode(_ buffer: CVPixelBuffer, _ pts: CMTime) {
        guard let encoder, CVPixelBufferGetWidth(buffer) == encoder.width, CVPixelBufferGetHeight(buffer) == encoder.height else { return }
        lastFrame = buffer
        encodedFrames += 1
        encoder.encode(buffer, pts: pts)
    }

    /// A keyframe on the next captured frame. If the screen is idle no frame comes, so the last
    /// image is encoded again shortly after.
    private func forceKeyframe() {
        guard let encoder else { return }
        encoder.requestKeyframe()
        let before = encodedFrames
        queue.asyncAfter(deadline: .now() + .milliseconds(40)) {
            guard self.encodedFrames == before, self.encoder === encoder, let buffer = self.lastFrame else { return }
            self.encodedFrames += 1
            encoder.encode(buffer, pts: CMClockGetTime(CMClockGetHostTimeClock()))
        }
    }

    private func send(_ frame: Data, keyframe: Bool, captureTsUs: UInt64) {
        guard let video, let session, session.state == .active else { return }
        let packets = VideoPackets.packetize(sessionId: session.sessionId, frameId: frameId, captureTsUs: captureTsUs,
                                             keyframe: keyframe, frame: frame)
        frameId &+= 1
        video.batch {
            for p in packets { video.send(content: p, completion: .idempotent) }
        }
    }

    private func teardown(reason: String) {
        let capturer = self.capturer
        self.capturer = nil
        encoder = nil
        lastFrame = nil
        session = nil
        connection = nil
        translator = nil
        displayBounds = nil
        video = nil
        applying = false
        pendingConfig = nil
        server.dropVideoFlows()
        Task {
            await capturer?.stop()
            await MainActor.run {
                VirtualDisplay.restore(self.savedLayout)
                self.savedLayout = [:]
                // Releasing the CGVirtualDisplay object removes the display.
                self.display = nil
                self.model.clientName = nil
                self.model.displayDescription = nil
                self.model.mainDisplay = false
                self.model.lastEndReason = reason
            }
        }
    }
}
