import CoreMedia
import Foundation
import HostCore
import VideoToolbox

/// Hardware H.264 encoder tuned for latency: no B-frames, low-latency rate control, keyframes
/// only on demand. Output is Annex B with SPS/PPS before every keyframe (docs/PROTOCOL.md).
final class H264Encoder {
    private var session: VTCompressionSession?
    private let lock = NSLock()
    private var forceKeyframe = true
    let width: Int
    let height: Int

    /// Annex B access unit, keyframe flag, capture time in µs (host clock).
    var onEncoded: ((Data, Bool, UInt64) -> Void)?

    init?(width: Int, height: Int, fps: Int, bitrateKbps: Int) {
        self.width = width
        self.height = height
        let spec: [CFString: Any] = [
            // Low-latency rate control (macOS 11.3+): no frame is held back to smooth the rate.
            kVTVideoEncoderSpecification_EnableLowLatencyRateControl: true,
            kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: true,
        ]
        var s: VTCompressionSession?
        let status = VTCompressionSessionCreate(
            allocator: nil, width: Int32(width), height: Int32(height), codecType: kCMVideoCodecType_H264,
            encoderSpecification: spec as CFDictionary, imageBufferAttributes: nil, compressedDataAllocator: nil,
            outputCallback: nil, refcon: nil, compressionSessionOut: &s)
        guard status == noErr, let s else { return nil }
        session = s

        func set(_ key: CFString, _ value: Any) {
            VTSessionSetProperty(s, key: key, value: value as CFTypeRef)
        }
        set(kVTCompressionPropertyKey_RealTime, kCFBooleanTrue as Any)
        set(kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse as Any)
        set(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_High_AutoLevel)
        set(kVTCompressionPropertyKey_H264EntropyMode, kVTH264EntropyMode_CABAC)
        set(kVTCompressionPropertyKey_ExpectedFrameRate, fps)
        set(kVTCompressionPropertyKey_AverageBitRate, bitrateKbps * 1000)
        // Keyframes are big: never on a timer, only when the client asks (start, loss, resize).
        set(kVTCompressionPropertyKey_MaxKeyFrameInterval, Int(Int32.max))
        set(kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, 0)
        VTCompressionSessionPrepareToEncodeFrames(s)
    }

    deinit {
        if let session {
            VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: .invalid)
            VTCompressionSessionInvalidate(session)
        }
    }

    func requestKeyframe() {
        lock.lock()
        forceKeyframe = true
        lock.unlock()
    }

    func encode(_ pixelBuffer: CVPixelBuffer, pts: CMTime) {
        guard let session else { return }
        lock.lock()
        let force = forceKeyframe
        forceKeyframe = false
        lock.unlock()
        let props = force ? [kVTEncodeFrameOptionKey_ForceKeyFrame: kCFBooleanTrue] as CFDictionary : nil
        let captureTsUs = UInt64(max(0, pts.seconds) * 1_000_000)
        VTCompressionSessionEncodeFrame(session, imageBuffer: pixelBuffer, presentationTimeStamp: pts, duration: .invalid,
                                        frameProperties: props, infoFlagsOut: nil) { [weak self] status, _, sampleBuffer in
            guard status == noErr, let sampleBuffer, let self else { return }
            self.emit(sampleBuffer, captureTsUs: captureTsUs)
        }
    }

    private func emit(_ sb: CMSampleBuffer, captureTsUs: UInt64) {
        guard CMSampleBufferDataIsReady(sb), let block = CMSampleBufferGetDataBuffer(sb) else { return }
        let attachments = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[CFString: Any]]
        let notSync = attachments?.first?[kCMSampleAttachmentKey_NotSync] as? Bool ?? false
        let keyframe = !notSync

        var parameterSets: [Data] = []
        var lengthSize: Int32 = 4
        if let fmt = CMSampleBufferGetFormatDescription(sb) {
            var count = 0
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, parameterSetIndex: 0, parameterSetPointerOut: nil,
                                                               parameterSetSizeOut: nil, parameterSetCountOut: &count,
                                                               nalUnitHeaderLengthOut: &lengthSize)
            if keyframe {
                for i in 0..<count {
                    var ptr: UnsafePointer<UInt8>?
                    var size = 0
                    if CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, parameterSetIndex: i, parameterSetPointerOut: &ptr,
                                                                          parameterSetSizeOut: &size, parameterSetCountOut: nil,
                                                                          nalUnitHeaderLengthOut: nil) == noErr, let ptr {
                        parameterSets.append(Data(bytes: ptr, count: size))
                    }
                }
            }
        }

        let length = CMBlockBufferGetDataLength(block)
        var avcc = Data(count: length)
        let copied = avcc.withUnsafeMutableBytes { buf in
            CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: length, destination: buf.baseAddress!)
        }
        guard copied == kCMBlockBufferNoErr,
              let annexB = AnnexB.fromAVCC(avcc, lengthSize: Int(lengthSize), parameterSets: parameterSets)
        else { return }
        onEncoded?(annexB, keyframe, captureTsUs)
    }
}
