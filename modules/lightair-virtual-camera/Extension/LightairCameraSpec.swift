import CoreMedia
import CoreMediaIO
import CoreVideo
import Foundation
import os

/// What the camera is: its names, the formats it offers, its custom properties and its log.
enum LightairCameraSpec {
    static let providerName = "Lightair Virtual Camera"
    static let manufacturer = "Lightair"
    static let deviceName = "Lightair Virtual Camera"
    static let model = "Lightair Virtual Camera"
    /// The stream other apps read.
    static let outputName = "Lightair Virtual Camera"
    /// The stream Lightair writes into.
    static let inputName = "Lightair Virtual Camera input"

    /// The picture sizes offered, the default first.
    static let sizes: [(width: Int32, height: Int32)] = [
        (1920, 1080), (1280, 720), (2560, 1440), (3840, 2160),
    ]

    /// The frame rates offered, the default first.
    static let framesPerSecond: [Int32] = [60, 30]
    static var defaultFrameDuration: CMTime { CMTime(value: 1, timescale: framesPerSecond[0]) }
    static var frameDurations: [CMTime] { framesPerSecond.map { CMTime(value: 1, timescale: $0) } }
    static var shortestFrameDuration: CMTime { frameDurations.min { CMTimeCompare($0, $1) < 0 }! }
    static var longestFrameDuration: CMTime { frameDurations.max { CMTimeCompare($0, $1) < 0 }! }

    /// What the stream apps read offers: every size in 4:2:0 video range (what video-call apps
    /// and browsers take natively, and half the bytes of BGRA) and in BGRA, 1080p 4:2:0 first.
    static let outputFormats: [LightairVideoFormat] = sizes.flatMap { size in
        [kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, kCVPixelFormatType_32BGRA].map {
            LightairVideoFormat(width: size.width, height: size.height, pixelFormat: $0)
        }
    }

    /// What the stream Lightair writes into offers: BGRA at every size (any size is taken).
    static let inputFormats: [LightairVideoFormat] = sizes.map {
        LightairVideoFormat(width: $0.width, height: $0.height, pixelFormat: kCVPixelFormatType_32BGRA)
    }

    /// How many apps are reading the camera, as a decimal string ("0", "1", …).
    /// Device property, selector 'LArd', global scope, main element.
    static let readersProperty = CMIOExtensionProperty(rawValue: "4cc_LArd_glob_0000")
    /// The format apps asked for, as "<width>x<height>@<frames a second>" ("1920x1080@60").
    /// Device property, selector 'LAfm', global scope, main element.
    static let formatProperty = CMIOExtensionProperty(rawValue: "4cc_LAfm_glob_0000")

    static let log = Logger(subsystem: "app.lightair.virtual-camera.extension", category: "camera")
}

/// One picture format: size and pixel format.
struct LightairVideoFormat: Equatable {
    let width: Int32
    let height: Int32
    let pixelFormat: OSType

    /// The format as a stream offers it, at every frame rate the camera supports.
    func makeStreamFormat() throws -> CMIOExtensionStreamFormat {
        var description: CMFormatDescription?
        let status = CMVideoFormatDescriptionCreate(
            allocator: kCFAllocatorDefault,
            codecType: pixelFormat,
            width: width,
            height: height,
            extensions: nil,
            formatDescriptionOut: &description
        )
        guard status == noErr, let description else {
            throw LightairCameraError.setup("the \(width)x\(height) stream format couldn't be made (\(status))")
        }
        return CMIOExtensionStreamFormat(
            formatDescription: description,
            maxFrameDuration: LightairCameraSpec.longestFrameDuration,
            minFrameDuration: LightairCameraSpec.shortestFrameDuration,
            validFrameDurations: LightairCameraSpec.frameDurations
        )
    }

    /// Whether `image` already has this size and pixel format.
    func matches(_ image: CVPixelBuffer) -> Bool {
        CVPixelBufferGetWidth(image) == Int(width)
            && CVPixelBufferGetHeight(image) == Int(height)
            && CVPixelBufferGetPixelFormatType(image) == pixelFormat
    }
}

/// The camera's identifiers, read from the extension's Info.plist.
struct LightairCameraIDs {
    let device: UUID
    let output: UUID
    let input: UUID

    init?(bundle: Bundle) {
        func uuid(_ key: String) -> UUID? {
            guard let text = bundle.object(forInfoDictionaryKey: key) as? String else {
                LightairCameraSpec.log.fault("Info.plist has no \(key, privacy: .public)")
                return nil
            }
            guard let id = UUID(uuidString: text) else {
                LightairCameraSpec.log.fault("Info.plist's \(key, privacy: .public) isn't a UUID")
                return nil
            }
            return id
        }
        guard let device = uuid("LightairCameraDeviceUUID"),
              let output = uuid("LightairCameraSourceUUID"),
              let input = uuid("LightairCameraSinkUUID")
        else { return nil }
        self.device = device
        self.output = output
        self.input = input
    }
}

enum LightairCameraError: LocalizedError {
    case setup(String)
    case unsupported(String)

    var errorDescription: String? {
        switch self {
        case .setup(let what): return "Lightair Virtual Camera couldn't start: \(what)"
        case .unsupported(let what): return "Lightair Virtual Camera doesn't support \(what)"
        }
    }
}

/// Now on the host clock, in nanoseconds (the clock both streams use).
func lightairHostTimeNanoseconds() -> UInt64 {
    clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
}

extension CMTime {
    /// The time in nanoseconds (0 if it isn't a usable, positive time).
    var lightairNanoseconds: UInt64 {
        guard isNumeric, CMTimeCompare(self, .zero) > 0 else { return 0 }
        return UInt64(CMTimeConvertScale(self, timescale: 1_000_000_000, method: .roundHalfAwayFromZero).value)
    }
}
