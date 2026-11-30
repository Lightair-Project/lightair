import CoreMediaIO
import Foundation

/// The whole camera, assembled: the provider, its one device and the device's two streams, with
/// the frame router between them. Lives for the life of the process.
final class LightairVirtualCamera {
    let provider: CMIOExtensionProvider

    private let settings: LightairCameraSettings
    private let router: LightairFrameRouter
    private let providerSource: LightairProviderSource
    private let deviceSource: LightairDeviceSource
    private let outputSource: LightairStreamSource
    private let inputSource: LightairStreamSource
    private let device: CMIOExtensionDevice
    private let output: CMIOExtensionStream
    private let input: CMIOExtensionStream

    init(ids: LightairCameraIDs) throws {
        settings = LightairCameraSettings()
        router = LightairFrameRouter(settings: settings)

        providerSource = LightairProviderSource(router: router)
        provider = CMIOExtensionProvider(source: providerSource, clientQueue: nil)

        deviceSource = LightairDeviceSource(settings: settings)
        device = CMIOExtensionDevice(
            localizedName: LightairCameraSpec.deviceName,
            deviceID: ids.device,
            legacyDeviceID: nil,
            source: deviceSource
        )

        outputSource = try LightairStreamSource(role: .output, settings: settings, router: router)
        output = CMIOExtensionStream(
            localizedName: LightairCameraSpec.outputName,
            streamID: ids.output,
            direction: .source,
            clockType: .hostTime,
            source: outputSource
        )

        inputSource = try LightairStreamSource(role: .input, settings: settings, router: router)
        input = CMIOExtensionStream(
            localizedName: LightairCameraSpec.inputName,
            streamID: ids.input,
            direction: .sink,
            clockType: .hostTime,
            source: inputSource
        )

        router.attach(device: device, output: output, input: input)

        // Lightair writes into the device's second stream, so the order here is part of the
        // interface: the stream apps read first, Lightair's input second.
        try device.addStream(output)
        try device.addStream(input)
        try provider.addDevice(device)
    }
}
