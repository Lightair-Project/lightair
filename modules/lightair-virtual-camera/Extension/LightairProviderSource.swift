import CoreMediaIO
import Foundation

/// The provider's answers: its name and manufacturer, and which clients are connected.
final class LightairProviderSource: NSObject, CMIOExtensionProviderSource {
    private let router: LightairFrameRouter

    init(router: LightairFrameRouter) {
        self.router = router
        super.init()
    }

    func connect(to client: CMIOExtensionClient) throws {
        LightairCameraSpec.log.info(
            "client connected: pid \(client.pid), \(client.signingID ?? "unsigned", privacy: .public)"
        )
    }

    func disconnect(from client: CMIOExtensionClient) {
        LightairCameraSpec.log.info("client disconnected: pid \(client.pid)")
        router.clientDisconnected(client)
    }

    var availableProperties: Set<CMIOExtensionProperty> {
        [.providerName, .providerManufacturer]
    }

    func providerProperties(forProperties properties: Set<CMIOExtensionProperty>) throws
        -> CMIOExtensionProviderProperties
    {
        let answer = CMIOExtensionProviderProperties(dictionary: [:])
        if properties.contains(.providerName) {
            answer.name = LightairCameraSpec.providerName
        }
        if properties.contains(.providerManufacturer) {
            answer.manufacturer = LightairCameraSpec.manufacturer
        }
        return answer
    }

    func setProviderProperties(_ providerProperties: CMIOExtensionProviderProperties) throws {
        // Nothing about the provider can be changed; requests are ignored.
    }
}
