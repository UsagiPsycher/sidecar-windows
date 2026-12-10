import Foundation
import HostCore
import Network

/// One TCP control connection: framing in, messages out. All callbacks run on `queue`.
final class ControlConnection {
    let connection: NWConnection
    private let queue: DispatchQueue
    private var reader = FrameReader()
    private var closed = false

    var onMessage: ((ClientMessage) -> Void)?
    var onClosed: ((String) -> Void)?

    var remoteDescription: String { "\(connection.endpoint)" }

    init(_ connection: NWConnection, queue: DispatchQueue) {
        self.connection = connection
        self.queue = queue
    }

    func start() {
        connection.stateUpdateHandler = { [weak self] state in
            switch state {
            case .failed(let error): self?.finish("connection failed: \(error)")
            case .cancelled: self?.finish("connection closed")
            default: break
            }
        }
        connection.start(queue: queue)
        receive()
    }

    private func receive() {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 64 * 1024) { [weak self] data, _, isComplete, error in
            guard let self else { return }
            if let data, !data.isEmpty {
                self.reader.push(data)
                do {
                    while let msg = try self.reader.nextClientMessage() {
                        self.onMessage?(msg)
                        if self.closed { return }
                    }
                } catch {
                    self.finish("invalid framing")
                    self.connection.cancel()
                    return
                }
            }
            if isComplete || error != nil {
                self.finish(error.map { "\($0)" } ?? "client closed the connection")
                self.connection.cancel()
                return
            }
            self.receive()
        }
    }

    func send(_ message: HostMessage) {
        guard !closed, let data = try? Framing.encode(message) else { return }
        connection.send(content: data, completion: .contentProcessed { _ in })
    }

    /// Sends what is queued, then closes.
    func close() {
        guard !closed else { return }
        // Hold the NWConnection in the closure: this object may be released before the send completes.
        let conn = connection
        conn.send(content: nil, contentContext: .finalMessage, isComplete: true, completion: .contentProcessed { _ in
            conn.cancel()
        })
    }

    private func finish(_ reason: String) {
        guard !closed else { return }
        closed = true
        onClosed?(reason)
    }
}

/// Listens for control connections (TCP, advertised over Bonjour) and probes (UDP).
final class HostServer {
    private let queue: DispatchQueue
    private var tcpListener: NWListener?
    private var udpListener: NWListener?
    private var udpConnections: [NWConnection] = []
    private(set) var controlPort: UInt16 = 0
    private(set) var videoPort: UInt16 = 0

    var onConnection: ((ControlConnection) -> Void)?
    /// A valid probe arrived: session id, and the UDP flow to send video on.
    var onProbe: ((UInt32, NWConnection) -> Void)?
    var onStateChange: ((String) -> Void)?

    init(queue: DispatchQueue) {
        self.queue = queue
    }

    /// Starts UDP first (its port goes into the Bonjour TXT record), then TCP.
    func start(serviceName: String?, hostId: String) {
        startUDP(port: defaultVideoPort) { [weak self] udpPort in
            self?.startTCP(port: defaultControlPort, serviceName: serviceName, hostId: hostId, udpPort: udpPort)
        }
    }

    func stop() {
        tcpListener?.cancel()
        udpListener?.cancel()
        tcpListener = nil
        udpListener = nil
        dropVideoFlows()
    }

    func dropVideoFlows() {
        udpConnections.forEach { $0.cancel() }
        udpConnections.removeAll()
    }

    private func startUDP(port: UInt16, ready: @escaping (UInt16) -> Void) {
        let params = NWParameters.udp
        params.allowLocalEndpointReuse = true
        guard let listener = try? NWListener(using: params, on: port == 0 ? .any : NWEndpoint.Port(rawValue: port)!) else {
            onStateChange?("cannot open the video port")
            return
        }
        listener.newConnectionHandler = { [weak self] conn in self?.acceptUDP(conn) }
        listener.stateUpdateHandler = { [weak self, weak listener] state in
            guard let self else { return }
            switch state {
            case .ready:
                self.videoPort = listener?.port?.rawValue ?? port
                ready(self.videoPort)
            case .failed:
                // Port taken: any free port works, clients learn it from hello_ack.
                listener?.cancel()
                if port != 0 { self.startUDP(port: 0, ready: ready) }
            default: break
            }
        }
        udpListener = listener
        listener.start(queue: queue)
    }

    private func acceptUDP(_ conn: NWConnection) {
        udpConnections.append(conn)
        conn.start(queue: queue)
        receiveProbe(conn)
    }

    private func receiveProbe(_ conn: NWConnection) {
        conn.receiveMessage { [weak self] data, _, _, error in
            guard let self, error == nil else { return }
            if let data, let probe = VideoPackets.parseProbe(data) {
                self.onProbe?(probe.sessionId, conn)
            }
            self.receiveProbe(conn)
        }
    }

    private func startTCP(port: UInt16, serviceName: String?, hostId: String, udpPort: UInt16) {
        let tcp = NWProtocolTCP.Options()
        tcp.noDelay = true
        let params = NWParameters(tls: nil, tcp: tcp)
        params.allowLocalEndpointReuse = true
        guard let listener = try? NWListener(using: params, on: port == 0 ? .any : NWEndpoint.Port(rawValue: port)!) else {
            onStateChange?("cannot open the control port")
            return
        }
        var txt = NWTXTRecord()
        txt["proto"] = "1"
        txt["udp"] = String(udpPort)
        txt["id"] = hostId
        listener.service = NWListener.Service(name: serviceName, type: serviceType, domain: nil, txtRecord: txt)
        listener.newConnectionHandler = { [weak self] conn in
            guard let self else { return }
            self.onConnection?(ControlConnection(conn, queue: self.queue))
        }
        listener.stateUpdateHandler = { [weak self, weak listener] state in
            guard let self else { return }
            switch state {
            case .ready:
                self.controlPort = listener?.port?.rawValue ?? port
                self.onStateChange?("ready")
            case .failed(let error):
                listener?.cancel()
                if port != 0 {
                    self.startTCP(port: 0, serviceName: serviceName, hostId: hostId, udpPort: udpPort)
                } else {
                    self.onStateChange?("network error: \(error)")
                }
            default: break
            }
        }
        tcpListener = listener
        listener.start(queue: queue)
    }
}
