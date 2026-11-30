import CoreMedia
import CoreMediaIO
import Foundation

/// One stream's answers. The same type serves both streams; `role` says which one it is, and
/// starting, stopping and format choices are passed on to the frame router.
final class LightairStreamSource: NSObject, CMIOExtensionStreamSource {
    enum Role {
        /// The stream other apps read (direction source).
        case output
        /// The stream Lightair writes into (direction sink).
        case input
    }

    /// Sink queue depth: enough to ride out a late pull, small enough to keep latency low.
    private static let inputQueueSize = 4
    private static let inputBuffersForStartup = 1

    let role: Role
    let formats: [CMIOExtensionStreamFormat]
    private let settings: LightairCameraSettings
    private let router: LightairFrameRouter

    init(role: Role, settings: LightairCameraSettings, router: LightairFrameRouter) throws {
        self.role = role
        self.settings = settings
        self.router = router
        let offered = role == .output ? LightairCameraSpec.outputFormats : LightairCameraSpec.inputFormats
        formats = try offered.map { try $0.makeStreamFormat() }
        super.init()
    }

    var availableProperties: Set<CMIOExtensionProperty> {
        let common: Set<CMIOExtensionProperty> = [
            .streamActiveFormatIndex, .streamFrameDuration, .streamMaxFrameDuration,
        ]
        switch role {
        case .output:
            return common
        case .input:
            return common.union([
                .streamSinkBufferQueueSize,
                .streamSinkBuffersRequiredForStartup,
                .streamSinkBufferUnderrunCount,
                .streamSinkEndOfData,
            ])
        }
    }

    func streamProperties(forProperties properties: Set<CMIOExtensionProperty>) throws
        -> CMIOExtensionStreamProperties
    {
        let answer = CMIOExtensionStreamProperties(dictionary: [:])
        switch role {
        case .output:
            let current = settings.snapshot
            if properties.contains(.streamActiveFormatIndex) {
                answer.activeFormatIndex = current.formatIndex
            }
            if properties.contains(.streamFrameDuration) {
                answer.frameDuration = current.frameDuration
            }
            if properties.contains(.streamMaxFrameDuration) {
                answer.maxFrameDuration = current.frameDuration
            }
        case .input:
            // Lightair's side takes any size at the camera's top rate; nothing here changes.
            if properties.contains(.streamActiveFormatIndex) {
                answer.activeFormatIndex = 0
            }
            if properties.contains(.streamFrameDuration) {
                answer.frameDuration = LightairCameraSpec.shortestFrameDuration
            }
            if properties.contains(.streamMaxFrameDuration) {
                answer.maxFrameDuration = LightairCameraSpec.shortestFrameDuration
            }
            if properties.contains(.streamSinkBufferQueueSize) {
                answer.sinkBufferQueueSize = Self.inputQueueSize
            }
            if properties.contains(.streamSinkBuffersRequiredForStartup) {
                answer.sinkBuffersRequiredForStartup = Self.inputBuffersForStartup
            }
            if properties.contains(.streamSinkBufferUnderrunCount) {
                answer.sinkBufferUnderrunCount = 0
            }
            if properties.contains(.streamSinkEndOfData) {
                answer.sinkEndOfData = 0
            }
        }
        return answer
    }

    func setStreamProperties(_ streamProperties: CMIOExtensionStreamProperties) throws {
        let index = streamProperties.activeFormatIndex
        let duration = streamProperties.frameDuration
        if let index, !formats.indices.contains(index) {
            throw LightairCameraError.unsupported("format \(index)")
        }
        if let duration,
           !LightairCameraSpec.frameDurations.contains(where: { CMTimeCompare($0, duration) == 0 })
        {
            throw LightairCameraError.unsupported("a frame duration of \(duration.seconds) s")
        }
        guard role == .output else { return }
        let (_, changed) = settings.update { state in
            if let index { state.formatIndex = index }
            if let duration { state.frameDuration = duration }
        }
        if changed {
            router.settingsChanged()
        }
    }

    func authorizedToStartStream(for client: CMIOExtensionClient) -> Bool {
        switch role {
        case .output: router.authoriseReader(client)
        case .input: router.authoriseWriter(client)
        }
        return true
    }

    func startStream() throws {
        switch role {
        case .output: router.readerStarted()
        case .input: router.writerStarted()
        }
    }

    func stopStream() throws {
        switch role {
        case .output: router.readerStopped()
        case .input: router.writerStopped()
        }
    }
}
