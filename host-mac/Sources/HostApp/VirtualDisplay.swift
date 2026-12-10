import CGVirtualDisplayBridge
import CoreGraphics
import Foundation
import HostCore

/// A virtual monitor that macOS treats like a real one: it shows up in System Settings > Displays,
/// windows can be moved to it, it can be the main display.
final class VirtualDisplay {
    private let display: CGVirtualDisplay
    var displayID: CGDirectDisplayID { display.displayID }

    /// The descriptor's handler must be set before the display exists; it forwards to this box.
    private final class Termination { var handler: (() -> Void)? }
    private let termination: Termination

    /// Called (on the main queue) if macOS tears the display down on its own.
    var onTerminated: (() -> Void)? {
        get { termination.handler }
        set { termination.handler = newValue }
    }

    init?(name: String) {
        let d = CGVirtualDisplayDescriptor()
        d.setDispatchQueue(DispatchQueue.main)
        d.name = name
        d.maxPixelsWide = 7680
        d.maxPixelsHigh = 4320
        // Physical size only sets the DPI macOS reports; a 27" 16:9 panel is a neutral choice.
        d.sizeInMillimeters = CGSize(width: 597, height: 336)
        d.vendorID = 0x5357 // "SW"
        d.productID = 0x0001
        d.serialNum = 0x0001
        let termination = Termination()
        d.terminationHandler = { _, _ in termination.handler?() }
        guard let display = CGVirtualDisplay(descriptor: d) else { return nil }
        self.display = display
        self.termination = termination
    }

    /// Global bounds in points (origin top-left of the main display).
    var bounds: Rect {
        let b = CGDisplayBounds(displayID)
        return Rect(x: b.origin.x, y: b.origin.y, width: b.size.width, height: b.size.height)
    }

    /// Applies a mode and returns what macOS actually uses, or nil on failure.
    ///
    /// Open question to settle on a real Mac (see MAC.md): with `hiDPI = 1`, are mode sizes in
    /// points or pixels? Both candidates are registered, then the mode with the requested pixel
    /// size *and* point size is selected explicitly, which works either way.
    func apply(_ cfg: DisplayConfig) -> DisplayConfig? {
        let scale = Int(cfg.scale)
        let pxW = Int(cfg.width), pxH = Int(cfg.height)
        let ptW = pxW / scale, ptH = pxH / scale
        let hz = Double(cfg.refreshHz)

        let settings = CGVirtualDisplaySettings()
        settings.hiDPI = scale == 2 ? 1 : 0
        var modes = [CGVirtualDisplayMode(width: UInt(ptW), height: UInt(ptH), refreshRate: hz)]
        if scale == 2 {
            modes.append(CGVirtualDisplayMode(width: UInt(pxW), height: UInt(pxH), refreshRate: hz))
        }
        settings.modes = modes
        guard display.applySettings(settings) else { return nil }

        selectMode(pixelWidth: pxW, pixelHeight: pxH, pointWidth: ptW, refresh: hz)

        guard let mode = CGDisplayCopyDisplayMode(displayID) else { return nil }
        let actualScale = mode.pixelWidth >= mode.width * 2 ? 2 : 1
        var out = cfg
        out.width = UInt32(mode.pixelWidth)
        out.height = UInt32(mode.pixelHeight)
        out.scale = UInt32(actualScale)
        return out
    }

    private func selectMode(pixelWidth: Int, pixelHeight: Int, pointWidth: Int, refresh: Double) {
        let options = [kCGDisplayShowDuplicateLowResolutionModes: kCFBooleanTrue] as CFDictionary
        guard let all = CGDisplayCopyAllDisplayModes(displayID, options) as? [CGDisplayMode] else { return }
        let match = all.first {
            $0.pixelWidth == pixelWidth && $0.pixelHeight == pixelHeight && $0.width == pointWidth
                && (refresh == 0 || abs($0.refreshRate - refresh) < 1 || $0.refreshRate == 0)
        }
        guard let mode = match else { return }
        var config: CGDisplayConfigRef?
        guard CGBeginDisplayConfiguration(&config) == .success, let config else { return }
        CGConfigureDisplayWithDisplayMode(config, displayID, mode, nil)
        if CGCompleteDisplayConfiguration(config, .forSession) != .success {
            CGCancelDisplayConfiguration(config)
        }
    }

    /// Makes this display the main one (menu bar, Dock, new windows): it moves to (0, 0) and the
    /// other displays are lined up to its right. The previous layout is returned for `restore`.
    func makeMain() -> [CGDirectDisplayID: CGPoint] {
        var count: UInt32 = 0
        CGGetActiveDisplayList(0, nil, &count)
        var ids = [CGDirectDisplayID](repeating: 0, count: Int(count))
        CGGetActiveDisplayList(count, &ids, &count)
        var previous: [CGDirectDisplayID: CGPoint] = [:]
        for id in ids { previous[id] = CGDisplayBounds(id).origin }

        var config: CGDisplayConfigRef?
        guard CGBeginDisplayConfiguration(&config) == .success, let config else { return previous }
        CGConfigureDisplayOrigin(config, displayID, 0, 0)
        var x = Int32(CGDisplayBounds(displayID).width)
        for id in ids where id != displayID {
            CGConfigureDisplayOrigin(config, id, x, 0)
            x += Int32(CGDisplayBounds(id).width)
        }
        if CGCompleteDisplayConfiguration(config, .forSession) != .success {
            CGCancelDisplayConfiguration(config)
        }
        return previous
    }

    static func restore(_ layout: [CGDirectDisplayID: CGPoint]) {
        var config: CGDisplayConfigRef?
        guard !layout.isEmpty, CGBeginDisplayConfiguration(&config) == .success, let config else { return }
        for (id, origin) in layout where CGDisplayIsActive(id) != 0 {
            CGConfigureDisplayOrigin(config, id, Int32(origin.x), Int32(origin.y))
        }
        if CGCompleteDisplayConfiguration(config, .forSession) != .success {
            CGCancelDisplayConfiguration(config)
        }
    }
}
