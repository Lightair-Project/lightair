//  A stand-in for Lightair.app, never shipped or run: it has Lightair's bundle id and the
//  entitlement to install system extensions, and embeds the camera extension, so that building
//  it with automatic signing makes Xcode create the provisioning profiles Lightair.app and its
//  extension are signed with (xtask/src/camera.rs). Lightair activates the extension itself.

print("Lightair's provisioning stand-in: run Lightair.app instead")
