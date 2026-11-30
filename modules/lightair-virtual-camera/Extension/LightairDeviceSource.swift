import CoreMediaIO
import Foundation
import IOKit.audio

/// The device's answers: its model, that it's a virtual device, and two read-only properties
/// for Lightair: how many apps are reading the camera and the format they asked for.
final class LightairDeviceSource: NSObject, CMIOExtensionDeviceSource {
    private let settings: LightairCameraSettings

    init(settings: LightairCameraSettings) {
        self.settings = settings
        super.init()
    }

    var availableProperties: Set<CMIOExtensionProperty> {
        [.deviceModel, .deviceTransportType, LightairCameraSpec.readersProperty, LightairCameraSpec.formatProperty]
    }

    func deviceProperties(forProperties properties: Set<CMIOExtensionProperty>) throws
        -> CMIOExtensionDeviceProperties
    {
        let answer = CMIOExtensionDeviceProperties(dictionary: [:])
        if properties.contains(.deviceModel) {
            answer.model = LightairCameraSpec.model
        }
        if properties.contains(.deviceTransportType) {
            answer.transportType = kIOAudioDeviceTransportTypeVirtual
        }
        let current = settings.snapshot
        for (property, value) in Self.lightairValues(current) where properties.contains(property) {
            answer.setPropertyState(lightairReadOnlyState(value), forProperty: property)
        }
        return answer
    }

    func setDeviceProperties(_ deviceProperties: CMIOExtensionDeviceProperties) throws {
        // Nothing about the device can be changed; requests are ignored.
    }

    /// The custom properties' values for `settings`.
    static func lightairValues(_ settings: LightairCameraSettings.Snapshot) -> [CMIOExtensionProperty: AnyObject] {
        [
            LightairCameraSpec.readersProperty: String(settings.readers) as NSString,
            LightairCameraSpec.formatProperty: settings.formatText as NSString,
        ]
    }
}
