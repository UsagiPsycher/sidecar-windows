import ApplicationServices
import CoreGraphics
import HostCore

/// Posts the events computed by HostCore.InputTranslator. Needs the Accessibility permission;
/// without it macOS drops the events silently.
final class InputInjector {
    private let source = CGEventSource(stateID: .hidSystemState)

    private func cg(_ p: Point) -> CGPoint { CGPoint(x: p.x, y: p.y) }

    private func types(_ b: MouseButton) -> (down: CGEventType, up: CGEventType, drag: CGEventType, button: CGMouseButton, number: Int64) {
        switch b {
        case .left: return (.leftMouseDown, .leftMouseUp, .leftMouseDragged, .left, 0)
        case .right: return (.rightMouseDown, .rightMouseUp, .rightMouseDragged, .right, 1)
        case .middle: return (.otherMouseDown, .otherMouseUp, .otherMouseDragged, .center, 2)
        case .back: return (.otherMouseDown, .otherMouseUp, .otherMouseDragged, .center, 3)
        case .forward: return (.otherMouseDown, .otherMouseUp, .otherMouseDragged, .center, 4)
        }
    }

    private func mouse(_ type: CGEventType, _ p: Point, _ b: MouseButton, clickCount: Int? = nil) {
        let t = types(b)
        guard let e = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: cg(p), mouseButton: t.button) else { return }
        // CGMouseButton only names left/right/center; back and forward need the raw number.
        e.setIntegerValueField(.mouseEventButtonNumber, value: t.number)
        if let clickCount { e.setIntegerValueField(.mouseEventClickState, value: Int64(clickCount)) }
        e.post(tap: .cghidEventTap)
    }

    private func key(_ code: UInt16, down: Bool, flags: UInt64, autorepeat: Bool = false, type: CGEventType? = nil) {
        guard let e = CGEvent(keyboardEventSource: source, virtualKey: CGKeyCode(code), keyDown: down) else { return }
        if let type { e.type = type }
        e.flags = CGEventFlags(rawValue: flags)
        if autorepeat { e.setIntegerValueField(.keyboardEventAutorepeat, value: 1) }
        e.post(tap: .cghidEventTap)
    }

    func post(_ event: InjectEvent) {
        switch event {
        case let .mouseMove(p, dragging):
            if let b = dragging {
                mouse(types(b).drag, p, b)
            } else {
                mouse(.mouseMoved, p, .left)
            }
        case let .mouseDown(b, p, count):
            mouse(types(b).down, p, b, clickCount: count)
        case let .mouseUp(b, p, count):
            mouse(types(b).up, p, b, clickCount: count)
        case let .scroll(v, h, unit):
            CGEvent(scrollWheelEvent2Source: source, units: unit == .pixel ? .pixel : .line, wheelCount: 2,
                    wheel1: v, wheel2: h, wheel3: 0)?.post(tap: .cghidEventTap)
        case let .keyDown(code, flags, autorepeat):
            key(code, down: true, flags: flags, autorepeat: autorepeat)
        case let .keyUp(code, flags):
            key(code, down: false, flags: flags)
        case let .flagsChanged(code, flags):
            key(code, down: true, flags: flags, type: .flagsChanged)
        }
    }
}

enum Permissions {
    static var screenRecording: Bool { CGPreflightScreenCaptureAccess() }
    static var accessibility: Bool { AXIsProcessTrusted() }

    /// Shows the system prompt the first time; afterwards the user has to flip the switch in
    /// System Settings > Privacy & Security.
    static func requestScreenRecording() {
        _ = CGRequestScreenCaptureAccess()
    }

    static func requestAccessibility() {
        let key = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
        _ = AXIsProcessTrustedWithOptions([key: true] as CFDictionary)
    }
}
