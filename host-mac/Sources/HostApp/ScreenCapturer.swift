import CoreMedia
import CoreVideo
import Foundation
import ScreenCaptureKit

/// Captures one display with ScreenCaptureKit and hands over NV12 pixel buffers.
///
/// ScreenCaptureKit only delivers a `.complete` frame when something changed on screen: an idle
/// display produces no frames at all, which is what keeps bandwidth near zero when nothing moves.
final class ScreenCapturer: NSObject, SCStreamOutput, SCStreamDelegate {
    private var stream: SCStream?
    private let outputQueue = DispatchQueue(label: "scw.capture", qos: .userInteractive)
    /// Pixel buffer and its presentation time (host clock).
    var onFrame: ((CVPixelBuffer, CMTime) -> Void)?
    var onStopped: ((Error?) -> Void)?

    private func configuration(width: Int, height: Int, fps: Int) -> SCStreamConfiguration {
        let c = SCStreamConfiguration()
        c.width = width
        c.height = height
        c.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(fps))
        // NV12, video range: what VideoToolbox's H.264 encoder takes without conversion.
        c.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        c.colorSpaceName = CGColorSpace.sRGB
        c.showsCursor = true
        c.queueDepth = 4
        c.capturesAudio = false
        return c
    }

    /// The SCDisplay for a display id. A display created a moment ago may take a few hundred
    /// milliseconds to show up in the shareable content.
    private func findDisplay(_ id: CGDirectDisplayID) async throws -> SCDisplay {
        for _ in 0..<30 {
            let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false)
            if let d = content.displays.first(where: { $0.displayID == id }) { return d }
            try await Task.sleep(nanoseconds: 100_000_000)
        }
        throw NSError(domain: "scw", code: 1, userInfo: [NSLocalizedDescriptionKey: "virtual display not visible to ScreenCaptureKit"])
    }

    func start(displayID: CGDirectDisplayID, width: Int, height: Int, fps: Int) async throws {
        let display = try await findDisplay(displayID)
        let filter = SCContentFilter(display: display, excludingWindows: [])
        let stream = SCStream(filter: filter, configuration: configuration(width: width, height: height, fps: fps), delegate: self)
        try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: outputQueue)
        try await stream.startCapture()
        self.stream = stream
    }

    func update(width: Int, height: Int, fps: Int) async throws {
        try await stream?.updateConfiguration(configuration(width: width, height: height, fps: fps))
    }

    func stop() async {
        try? await stream?.stopCapture()
        stream = nil
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen, sampleBuffer.isValid,
              let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
              let rawStatus = attachments.first?[.status] as? Int,
              SCFrameStatus(rawValue: rawStatus) == .complete,
              let pixelBuffer = sampleBuffer.imageBuffer
        else { return }
        onFrame?(pixelBuffer, sampleBuffer.presentationTimeStamp)
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        onStopped?(error)
    }
}
