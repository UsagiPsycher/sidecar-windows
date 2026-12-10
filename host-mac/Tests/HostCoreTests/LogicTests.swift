import Foundation
import XCTest
@testable import HostCore

final class FramingTests: XCTestCase {
    func testRoundTripInSmallPieces() throws {
        let messages: [ClientMessage] = [.keyframeRequest, .key(code: 4, down: true), .ping(id: 1, tUs: 2)]
        var stream = Data()
        for m in messages { stream.append(try Framing.encode(m)) }
        var reader = FrameReader()
        var out: [ClientMessage] = []
        var i = 0
        while i < stream.count {
            reader.push(stream.subdata(in: i..<min(i + 3, stream.count)))
            i += 3
            while let m = try reader.nextClientMessage() { out.append(m) }
        }
        XCTAssertEqual(out, messages)
    }

    func testRejectsBadLength() {
        var r = FrameReader()
        r.push(Data([0, 0, 0, 0]))
        XCTAssertThrowsError(try r.nextBody())
        var r2 = FrameReader()
        r2.push(Data([0, 0x10, 0, 1]))
        XCTAssertThrowsError(try r2.nextBody())
    }

    func testGarbageBodyIsReportedNotFatal() throws {
        var r = FrameReader()
        r.push(Data([0, 0, 0, 3]) + Data("abc".utf8))
        XCTAssertEqual(try r.nextClientMessage(), .unknown(type: ""))
    }

    func testUnknownErrorCodeBecomesInternal() throws {
        let m = try JSONDecoder().decode(HostMessage.self, from: Data(#"{"type":"error","code":"later","message":"x"}"#.utf8))
        XCTAssertEqual(m, .error(code: .internal, message: "x"))
    }
}

final class AnnexBTests: XCTestCase {
    func testConvertsAVCCAndPrependsParameterSets() {
        let avcc = Data([0, 0, 0, 2, 0x65, 0xAA, 0, 0, 0, 1, 0x41])
        let out = AnnexB.fromAVCC(avcc, parameterSets: [Data([0x67, 1]), Data([0x68, 2])])
        XCTAssertEqual(out, Data([0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65, 0xAA, 0, 0, 0, 1, 0x41]))
    }

    func testTruncatedInput() {
        XCTAssertNil(AnnexB.fromAVCC(Data([0, 0, 0, 5, 1])))
        XCTAssertNil(AnnexB.fromAVCC(Data([0, 0])))
    }
}

final class InputTranslatorTests: XCTestCase {
    let bounds = Rect(x: 1440, y: 0, width: 1280, height: 800)

    func testMapsNormalizedPointsInsideTheDisplay() {
        let t = InputTranslator(displayBounds: bounds)
        XCTAssertEqual(t.point(x: 0, y: 0), Point(x: 1440, y: 0))
        XCTAssertEqual(t.point(x: 0.5, y: 0.5), Point(x: 2080, y: 400))
        XCTAssertEqual(t.point(x: 1, y: 1), Point(x: 2719, y: 799))
        XCTAssertEqual(t.point(x: -3, y: .nan), Point(x: 1440, y: 0))
    }

    func testDoubleClickAndDrag() {
        let t = InputTranslator(displayBounds: bounds)
        XCTAssertEqual(t.translate(.mouseButton(button: .left, down: true, x: 0.5, y: 0.5), now: 10).last,
                       .mouseDown(.left, Point(x: 2080, y: 400), clickCount: 1))
        XCTAssertEqual(t.translate(.mouseButton(button: .left, down: false, x: 0.5, y: 0.5), now: 10.1).last,
                       .mouseUp(.left, Point(x: 2080, y: 400), clickCount: 1))
        XCTAssertEqual(t.translate(.mouseButton(button: .left, down: true, x: 0.5, y: 0.5), now: 10.3).last,
                       .mouseDown(.left, Point(x: 2080, y: 400), clickCount: 2))
        XCTAssertEqual(t.translate(.mouseMove(x: 0.6, y: 0.5), now: 10.35),
                       [.mouseMove(Point(x: 2208, y: 400), dragging: .left)])
        _ = t.translate(.mouseButton(button: .left, down: false, x: 0.6, y: 0.5), now: 10.4)
        // Too late for a triple click.
        XCTAssertEqual(t.translate(.mouseButton(button: .left, down: true, x: 0.6, y: 0.5), now: 12).last,
                       .mouseDown(.left, Point(x: 2208, y: 400), clickCount: 1))
    }

    func testScrollSignAndRemainders() {
        let t = InputTranslator(displayBounds: bounds)
        XCTAssertEqual(t.translate(.scroll(dx: 0, dy: 2.6, unit: .pixel), now: 0), [.scroll(vertical: -2, horizontal: 0, unit: .pixel)])
        XCTAssertEqual(t.translate(.scroll(dx: 0, dy: 0.5, unit: .pixel), now: 0), [.scroll(vertical: -1, horizontal: 0, unit: .pixel)])
        XCTAssertEqual(t.translate(.scroll(dx: 0, dy: 0.05, unit: .pixel), now: 0), [])
    }

    func testModifiersAndShortcuts() {
        let t = InputTranslator(displayBounds: bounds)
        XCTAssertEqual(t.translate(.key(code: 0xE3, down: true), now: 0),
                       [.flagsChanged(keyCode: 0x37, flags: EventFlags.command | EventFlags.deviceLeftCommand)])
        XCTAssertEqual(t.translate(.key(code: 0x06, down: true), now: 0),
                       [.keyDown(keyCode: 0x08, flags: EventFlags.command | EventFlags.deviceLeftCommand, autorepeat: false)])
        XCTAssertEqual(t.translate(.key(code: 0x06, down: true), now: 0),
                       [.keyDown(keyCode: 0x08, flags: EventFlags.command | EventFlags.deviceLeftCommand, autorepeat: true)])
        XCTAssertEqual(t.translate(.key(code: 0x06, down: false), now: 0).count, 1)
        XCTAssertEqual(t.translate(.key(code: 0x06, down: false), now: 0), [], "a second key up is ignored")
        XCTAssertEqual(t.translate(.key(code: 0xE3, down: false), now: 0), [.flagsChanged(keyCode: 0x37, flags: 0)])
    }

    func testArrowsCarryFnAndKeypadFlags() {
        let t = InputTranslator(displayBounds: bounds)
        XCTAssertEqual(t.translate(.key(code: 0x50, down: true), now: 0),
                       [.keyDown(keyCode: 0x7B, flags: EventFlags.numericPad | EventFlags.secondaryFn, autorepeat: false)])
    }

    func testReleaseAllLetsGoOfEverything() {
        let t = InputTranslator(displayBounds: bounds)
        _ = t.translate(.key(code: 0xE1, down: true), now: 0)
        _ = t.translate(.key(code: 0x04, down: true), now: 0)
        _ = t.translate(.mouseButton(button: .right, down: true, x: 0.1, y: 0.1), now: 0)
        let out = t.translate(.releaseAll, now: 0)
        XCTAssertEqual(out.count, 3)
        guard case .mouseUp(.right, _, _) = out[0] else { return XCTFail("button first") }
        XCTAssertEqual(out[1], .keyUp(keyCode: 0x00, flags: EventFlags.shift | EventFlags.deviceLeftShift))
        XCTAssertEqual(out[2], .flagsChanged(keyCode: 0x38, flags: 0))
        XCTAssertEqual(t.currentFlags, 0)
        XCTAssertEqual(t.translate(.releaseAll, now: 0), [])
    }

    func testCapsLockToggles() {
        let t = InputTranslator(displayBounds: bounds)
        XCTAssertEqual(t.translate(.key(code: 0x39, down: true), now: 0), [.flagsChanged(keyCode: 0x39, flags: EventFlags.alphaShift)])
        XCTAssertEqual(t.translate(.key(code: 0x39, down: false), now: 0), [])
        XCTAssertEqual(t.translate(.key(code: 0x39, down: true), now: 0), [.flagsChanged(keyCode: 0x39, flags: 0)])
    }
}

final class HostSessionTests: XCTestCase {
    private func makeSession(trust: TrustStore = MemoryTrustStore(), pin: String = "123456") -> (HostSession, PinGate) {
        let gate = PinGate(generate: { pin })
        let input = InputTranslator(displayBounds: Rect(x: 0, y: 0, width: 1000, height: 1000))
        let s = HostSession(sessionId: 42, policy: HostPolicy(hostName: "Mac", udpPort: 47801), trust: trust, pinGate: gate,
                            input: input, clock: { 0 })
        return (s, gate)
    }

    private func hello(pin: String?) -> ClientMessage {
        .hello(protocolVersion: 1, clientId: "pc-1", clientName: "PC", appVersion: "0.1.0", pin: pin)
    }

    func testPinFlow() {
        let trust = MemoryTrustStore()
        var (s, _) = makeSession(trust: trust)
        XCTAssertEqual(s.handle(hello(pin: nil)).first, .send(.error(code: .pinRequired, message: "Enter the PIN shown on the Mac")))
        XCTAssertEqual(s.state, .closed)

        (s, _) = makeSession(trust: trust)
        XCTAssertEqual(s.handle(hello(pin: "000000")).first, .send(.error(code: .pinInvalid, message: "Wrong PIN")))

        (s, _) = makeSession(trust: trust)
        let ok = s.handle(hello(pin: "123456"))
        XCTAssertEqual(ok.first, .send(.helloAck(protocolVersion: 1, hostName: "Mac", sessionId: 42, udpPort: 47801, codecs: ["h264"])))
        XCTAssertTrue(trust.isTrusted(clientId: "pc-1"))

        // Trusted now: no PIN needed.
        (s, _) = makeSession(trust: trust)
        XCTAssertEqual(s.handle(hello(pin: nil)).count, 2)
        XCTAssertEqual(s.state, .active)
    }

    func testPinChangesAfterRepeatedFailures() {
        var n = 0
        let gate = PinGate(generate: { n += 1; return String(format: "%06d", n) })
        var changed: String?
        gate.onChange = { changed = $0 }
        for _ in 0..<PinGate.maxFailures { XCTAssertFalse(gate.check("999999")) }
        XCTAssertEqual(changed, "000002")
        XCTAssertFalse(gate.check("000001"))
        XCTAssertTrue(gate.check("000002"))
    }

    func testFirstMessageMustBeHello() {
        let (s, _) = makeSession()
        XCTAssertEqual(s.handle(.keyframeRequest).first, .send(.error(code: .badRequest, message: "expected hello")))
    }

    func testDisplayConfigIsValidatedAndClamped() {
        let (s, _) = makeSession()
        _ = s.handle(hello(pin: "123456"))
        let bad = DisplayConfig(width: 641, height: 480, scale: 1, refreshHz: 60, bitrateKbps: 1)
        guard case .send(.error(.badRequest, _))? = s.handle(.displayConfig(bad)).first else { return XCTFail() }
        let req = DisplayConfig(width: 2560, height: 1440, scale: 2, refreshHz: 120, bitrateKbps: 500_000)
        XCTAssertEqual(s.handle(.displayConfig(req)),
                       [.applyDisplay(DisplayConfig(width: 2560, height: 1440, scale: 2, refreshHz: 60, bitrateKbps: 150_000))])
        XCTAssertEqual(s.displayApplied(DisplayConfig(width: 2560, height: 1440, scale: 2, refreshHz: 60, bitrateKbps: 150_000)),
                       [.send(.displayReady(width: 2560, height: 1440, scale: 2, refreshHz: 60, codec: "h264"))])
    }

    func testPingKeyframeInputAndEnd() {
        let (s, _) = makeSession()
        _ = s.handle(hello(pin: "123456"))
        XCTAssertEqual(s.handle(.ping(id: 3, tUs: 99)), [.send(.pong(id: 3, tUs: 99))])
        XCTAssertEqual(s.handle(.keyframeRequest), [.forceKeyframe])
        XCTAssertEqual(s.handle(.unknown(type: "future")), [])
        XCTAssertEqual(s.handle(.key(code: 0xE0, down: true)).count, 1)
        // Ending releases the held Control key.
        let end = s.handle(.bye(reason: "user"))
        XCTAssertEqual(end.first, .inject(.flagsChanged(keyCode: 0x3B, flags: 0)))
        XCTAssertEqual(end.suffix(2), [.close, .ended(reason: "user")])
        XCTAssertEqual(s.handle(.keyframeRequest), [])
    }

    func testHangUpSaysBye() {
        let (s, _) = makeSession()
        _ = s.handle(hello(pin: "123456"))
        XCTAssertEqual(s.hangUp(reason: "user").first, .send(.bye(reason: "user")))
    }
}
