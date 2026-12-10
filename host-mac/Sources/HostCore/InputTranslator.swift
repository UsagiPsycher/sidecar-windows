import Foundation

/// A point in global display coordinates (points, origin at the top-left of the main display),
/// like CGPoint, without depending on CoreGraphics.
public struct Point: Equatable, Sendable {
    public var x: Double
    public var y: Double
    public init(x: Double, y: Double) { self.x = x; self.y = y }
}

public struct Rect: Equatable, Sendable {
    public var x: Double, y: Double, width: Double, height: Double
    public init(x: Double, y: Double, width: Double, height: Double) {
        self.x = x; self.y = y; self.width = width; self.height = height
    }
}

/// What the injector must post, one-to-one with CGEvents. See HostApp/InputInjector.swift.
public enum InjectEvent: Equatable, Sendable {
    /// `dragging` is the button held while moving, if any (leftMouseDragged etc.).
    case mouseMove(Point, dragging: MouseButton?)
    case mouseDown(MouseButton, Point, clickCount: Int)
    case mouseUp(MouseButton, Point, clickCount: Int)
    /// Scroll deltas in CGEvent convention: positive `vertical` scrolls up. Integers, as CGEvent wants.
    case scroll(vertical: Int32, horizontal: Int32, unit: ScrollUnit)
    case keyDown(keyCode: UInt16, flags: UInt64, autorepeat: Bool)
    case keyUp(keyCode: UInt16, flags: UInt64)
    /// A modifier went down or up: CGEvent type flagsChanged with the new flags.
    case flagsChanged(keyCode: UInt16, flags: UInt64)
}

/// Turns protocol input messages into injectable events. Keeps track of what is held so it can
/// release everything on `release_all` or at the end of a session, and computes click counts.
/// Pure logic: no CoreGraphics, so it is unit-tested on any platform.
public final class InputTranslator {
    /// Bounds of the virtual display in global points. Updated when the display changes.
    public var displayBounds: Rect
    public var doubleClickInterval: TimeInterval
    /// Max distance in points between clicks of a double click.
    public var doubleClickSlop: Double = 4

    private var heldKeys: Set<UInt16> = []
    private var heldButtons: [MouseButton] = []
    private var capsLock = false
    private var lastPoint: Point
    private var lastDown: (button: MouseButton, at: TimeInterval, point: Point, count: Int)?
    private var clickCountForUp: [MouseButton: Int] = [:]
    private var scrollRemainder = (v: 0.0, h: 0.0)

    public init(displayBounds: Rect, doubleClickInterval: TimeInterval = 0.5) {
        self.displayBounds = displayBounds
        self.doubleClickInterval = doubleClickInterval
        self.lastPoint = Point(x: displayBounds.x + displayBounds.width / 2, y: displayBounds.y + displayBounds.height / 2)
    }

    /// Normalized stream position → global point. The right and bottom edges map to the last
    /// point inside the display, not to the neighbouring display.
    public func point(x: Double, y: Double) -> Point {
        let clamp = { (v: Double) in v.isFinite ? min(1, max(0, v)) : 0 }
        let b = displayBounds
        return Point(x: b.x + min(clamp(x) * b.width, b.width - 1), y: b.y + min(clamp(y) * b.height, b.height - 1))
    }

    public var currentFlags: UInt64 {
        var f: UInt64 = capsLock ? EventFlags.alphaShift : 0
        for k in heldKeys { f |= EventFlags.modifierFlags(forHID: k) ?? 0 }
        return f
    }

    /// `now` is a monotonic time in seconds (ProcessInfo.systemUptime in the app).
    public func translate(_ message: ClientMessage, now: TimeInterval) -> [InjectEvent] {
        switch message {
        case let .mouseMove(x, y):
            lastPoint = point(x: x, y: y)
            return [.mouseMove(lastPoint, dragging: heldButtons.first)]

        case let .mouseButton(button, down, x, y):
            let p = point(x: x, y: y)
            var out: [InjectEvent] = []
            if p != lastPoint {
                out.append(.mouseMove(p, dragging: heldButtons.first))
                lastPoint = p
            }
            if down {
                guard !heldButtons.contains(button) else { return out }
                var count = 1
                if let last = lastDown, last.button == button, now - last.at <= doubleClickInterval,
                   abs(last.point.x - p.x) <= doubleClickSlop, abs(last.point.y - p.y) <= doubleClickSlop {
                    count = last.count + 1
                }
                lastDown = (button, now, p, count)
                clickCountForUp[button] = count
                heldButtons.append(button)
                out.append(.mouseDown(button, p, clickCount: count))
            } else {
                guard let i = heldButtons.firstIndex(of: button) else { return out }
                heldButtons.remove(at: i)
                out.append(.mouseUp(button, p, clickCount: clickCountForUp.removeValue(forKey: button) ?? 1))
            }
            return out

        case let .scroll(dx, dy, unit):
            // DOM convention (positive dy = content scrolls down) → CGEvent (positive = up).
            let v = -(dy.isFinite ? dy : 0) + scrollRemainder.v
            let h = -(dx.isFinite ? dx : 0) + scrollRemainder.h
            let vi = Int32(clamping: Int(v.rounded(.towardZero)))
            let hi = Int32(clamping: Int(h.rounded(.towardZero)))
            scrollRemainder = (v - Double(vi), h - Double(hi))
            if vi == 0 && hi == 0 { return [] }
            return [.scroll(vertical: vi, horizontal: hi, unit: unit)]

        case let .key(code, down):
            guard let mac = KeyMap.macKeyCode(forHID: code) else { return [] }
            if code == 0x39 { // Caps Lock toggles on press
                if down { capsLock.toggle() }
                return down ? [.flagsChanged(keyCode: mac, flags: currentFlags)] : []
            }
            if EventFlags.modifierFlags(forHID: code) != nil {
                if down { heldKeys.insert(code) } else { heldKeys.remove(code) }
                return [.flagsChanged(keyCode: mac, flags: currentFlags)]
            }
            var flags = currentFlags
            if EventFlags.isNumericPad(hid: code) { flags |= EventFlags.numericPad }
            if EventFlags.isFunctionFlagKey(hid: code) { flags |= EventFlags.secondaryFn }
            if down {
                let repeatPress = heldKeys.contains(code)
                heldKeys.insert(code)
                return [.keyDown(keyCode: mac, flags: flags, autorepeat: repeatPress)]
            }
            guard heldKeys.remove(code) != nil else { return [] }
            return [.keyUp(keyCode: mac, flags: flags)]

        case .releaseAll:
            return releaseAll()

        default:
            return []
        }
    }

    /// Releases every held key and button. Also called when a session ends.
    public func releaseAll() -> [InjectEvent] {
        var out: [InjectEvent] = []
        for b in heldButtons { out.append(.mouseUp(b, lastPoint, clickCount: clickCountForUp[b] ?? 1)) }
        heldButtons.removeAll()
        clickCountForUp.removeAll()
        // Ordinary keys first, then modifiers, so no shortcut fires on the way out.
        let (mods, keys) = heldKeys.sorted().reduce(into: ([UInt16](), [UInt16]())) { acc, k in
            if EventFlags.modifierFlags(forHID: k) != nil { acc.0.append(k) } else { acc.1.append(k) }
        }
        for k in keys {
            heldKeys.remove(k)
            if let mac = KeyMap.macKeyCode(forHID: k) { out.append(.keyUp(keyCode: mac, flags: currentFlags)) }
        }
        for k in mods {
            heldKeys.remove(k)
            if let mac = KeyMap.macKeyCode(forHID: k) { out.append(.flagsChanged(keyCode: mac, flags: currentFlags)) }
        }
        return out
    }
}
