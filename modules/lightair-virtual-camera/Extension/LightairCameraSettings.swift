import CoreMedia
import CoreMediaIO
import Foundation

/// The settings apps choose (the output's format and frame rate) and the reader count, shared
/// between the property callbacks (any thread) and the frame router (its own queue).
final class LightairCameraSettings {
    struct Snapshot {
        var formatIndex = 0
        var frameDuration = LightairCameraSpec.defaultFrameDuration
        var readers = 0

        var format: LightairVideoFormat { LightairCameraSpec.outputFormats[formatIndex] }

        /// Whole frames a second at the chosen frame duration.
        var framesPerSecond: Int {
            let seconds = frameDuration.seconds
            return seconds > 0 ? Int((1 / seconds).rounded()) : 0
        }

        /// The format as the 'LAfm' property gives it: "1920x1080@60".
        var formatText: String { "\(format.width)x\(format.height)@\(framesPerSecond)" }
    }

    private let lock = NSLock()
    private var state = Snapshot()

    var snapshot: Snapshot {
        lock.lock()
        defer { lock.unlock() }
        return state
    }

    /// Changes the settings; returns the new snapshot and whether anything changed.
    @discardableResult
    func update(_ change: (inout Snapshot) -> Void) -> (Snapshot, Bool) {
        lock.lock()
        defer { lock.unlock() }
        let before = state
        change(&state)
        let changed = before.formatIndex != state.formatIndex
            || CMTimeCompare(before.frameDuration, state.frameDuration) != 0
            || before.readers != state.readers
        return (state, changed)
    }
}

/// A read-only property's state.
func lightairReadOnlyState(_ value: AnyObject) -> CMIOExtensionPropertyState<AnyObject> {
    CMIOExtensionPropertyState(
        value: value,
        attributes: CMIOExtensionPropertyAttributes(minValue: nil, maxValue: nil, validValues: nil, readOnly: true)
    )
}
