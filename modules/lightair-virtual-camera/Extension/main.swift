import CoreMediaIO
import Foundation

// The extension's entry point: build the camera, offer it to the system, then serve forever.

guard let ids = LightairCameraIDs(bundle: .main) else {
    LightairCameraSpec.log.fault("the camera's identifiers are missing; stopping")
    exit(1)
}

let camera: LightairVirtualCamera
do {
    camera = try LightairVirtualCamera(ids: ids)
} catch {
    LightairCameraSpec.log.fault("\(error.localizedDescription, privacy: .public)")
    exit(1)
}

CMIOExtensionProvider.startService(provider: camera.provider)
LightairCameraSpec.log.info("Lightair Virtual Camera is running")
CFRunLoopRun()
