import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox

/// Turns pictures of any size and pixel format into one output format, on the GPU: scaled to fit
/// with black bars, colour converted to BT.709, into IOSurface-backed buffers from a pool.
/// Pictures already in the output format go through untouched. Used only on the router's queue.
final class LightairFrameConverter {
    let format: LightairVideoFormat

    private let pool: CVPixelBufferPool
    private let session: VTPixelTransferSession
    private var description: CMVideoFormatDescription?

    /// Most buffers the pool hands out at once (apps hold a few while they encode or draw);
    /// past this a conversion is skipped rather than memory growing.
    private static let poolLimit = 12

    init?(format: LightairVideoFormat) {
        self.format = format
        let isYCbCr = format.pixelFormat != kCVPixelFormatType_32BGRA

        var colour: [CFString: Any] = [
            kCVImageBufferColorPrimariesKey: kCVImageBufferColorPrimaries_ITU_R_709_2,
            kCVImageBufferTransferFunctionKey: kCVImageBufferTransferFunction_ITU_R_709_2,
        ]
        if isYCbCr {
            colour[kCVImageBufferYCbCrMatrixKey] = kCVImageBufferYCbCrMatrix_ITU_R_709_2
        }
        let bufferAttributes: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: format.pixelFormat,
            kCVPixelBufferWidthKey: format.width,
            kCVPixelBufferHeightKey: format.height,
            kCVPixelBufferIOSurfacePropertiesKey: [CFString: Any](),
            kCVBufferPropagatedAttachmentsKey: colour,
        ]
        let poolAttributes: [CFString: Any] = [kCVPixelBufferPoolMinimumBufferCountKey: 3]
        var pool: CVPixelBufferPool?
        let poolStatus = CVPixelBufferPoolCreate(
            kCFAllocatorDefault, poolAttributes as CFDictionary, bufferAttributes as CFDictionary, &pool
        )
        guard poolStatus == kCVReturnSuccess, let pool else {
            LightairCameraSpec.log.error("pixel buffer pool for \(format.width)x\(format.height) failed (\(poolStatus))")
            return nil
        }

        var session: VTPixelTransferSession?
        let sessionStatus = VTPixelTransferSessionCreate(allocator: kCFAllocatorDefault, pixelTransferSessionOut: &session)
        guard sessionStatus == noErr, let session else {
            LightairCameraSpec.log.error("pixel transfer session failed (\(sessionStatus))")
            return nil
        }
        var settings: [CFString: CFTypeRef] = [
            kVTPixelTransferPropertyKey_ScalingMode: kVTScalingMode_Letterbox,
            kVTPixelTransferPropertyKey_RealTime: kCFBooleanTrue,
            kVTPixelTransferPropertyKey_DestinationColorPrimaries: kCVImageBufferColorPrimaries_ITU_R_709_2,
            kVTPixelTransferPropertyKey_DestinationTransferFunction: kCVImageBufferTransferFunction_ITU_R_709_2,
        ]
        if isYCbCr {
            settings[kVTPixelTransferPropertyKey_DestinationYCbCrMatrix] = kCVImageBufferYCbCrMatrix_ITU_R_709_2
        }
        for (key, value) in settings {
            let status = VTSessionSetProperty(session, key: key, value: value)
            if status != noErr {
                LightairCameraSpec.log.error("pixel transfer setting \(key as String, privacy: .public) failed (\(status))")
            }
        }

        self.pool = pool
        self.session = session
    }

    deinit {
        VTPixelTransferSessionInvalidate(session)
    }

    /// `image` in the output format: itself when it already is (no copy), else a converted copy.
    /// Nil when the conversion fails or too many buffers are out.
    func conform(_ image: CVPixelBuffer) -> CVPixelBuffer? {
        if format.matches(image) {
            return image
        }
        var output: CVPixelBuffer?
        let auxiliary = [kCVPixelBufferPoolAllocationThresholdKey: Self.poolLimit] as CFDictionary
        let made = CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(kCFAllocatorDefault, pool, auxiliary, &output)
        guard made == kCVReturnSuccess, let output else {
            if made == kCVReturnWouldExceedAllocationThreshold {
                LightairCameraSpec.log.debug("all output buffers are in use; a frame was skipped")
            } else {
                LightairCameraSpec.log.error("output buffer failed (\(made))")
            }
            return nil
        }
        // Pictures without colour information are taken as sRGB, which is what Lightair renders.
        if CVBufferCopyAttachment(image, kCVImageBufferColorPrimariesKey, nil) == nil {
            CVBufferSetAttachment(
                image, kCVImageBufferColorPrimariesKey, kCVImageBufferColorPrimaries_ITU_R_709_2, .shouldPropagate
            )
            CVBufferSetAttachment(
                image, kCVImageBufferTransferFunctionKey, kCVImageBufferTransferFunction_sRGB, .shouldPropagate
            )
        }
        let status = VTPixelTransferSessionTransferImage(session, from: image, to: output)
        guard status == noErr else {
            LightairCameraSpec.log.error("pixel transfer failed (\(status))")
            return nil
        }
        return output
    }

    /// A sample buffer holding `image`, stamped at `hostTime` (nanoseconds on the host clock).
    func makeSample(_ image: CVPixelBuffer, hostTime: UInt64, duration: CMTime) -> CMSampleBuffer? {
        if description == nil || !CMVideoFormatDescriptionMatchesImageBuffer(description!, imageBuffer: image) {
            description = nil
            var made: CMVideoFormatDescription?
            let status = CMVideoFormatDescriptionCreateForImageBuffer(
                allocator: kCFAllocatorDefault, imageBuffer: image, formatDescriptionOut: &made
            )
            guard status == noErr, let made else {
                LightairCameraSpec.log.error("format description failed (\(status))")
                return nil
            }
            description = made
        }
        guard let description else { return nil }
        var timing = CMSampleTimingInfo(
            duration: duration,
            presentationTimeStamp: CMTime(value: CMTimeValue(hostTime), timescale: 1_000_000_000),
            decodeTimeStamp: .invalid
        )
        var sample: CMSampleBuffer?
        let status = CMSampleBufferCreateReadyWithImageBuffer(
            allocator: kCFAllocatorDefault,
            imageBuffer: image,
            formatDescription: description,
            sampleTiming: &timing,
            sampleBufferOut: &sample
        )
        guard status == noErr else {
            LightairCameraSpec.log.error("sample buffer failed (\(status))")
            return nil
        }
        return sample
    }
}
