import CoreGraphics
import CoreVideo
import Foundation
import ImageIO

/// The picture shown while Lightair isn't sending: placeholder.png drawn once into a 1920×1080
/// BGRA buffer, which the frame converter then turns into whatever format apps chose.
enum LightairPlaceholder {
    private static let width = 1920
    private static let height = 1080

    static func render() -> CVPixelBuffer? {
        var made: CVPixelBuffer?
        let attributes: [CFString: Any] = [
            kCVPixelBufferIOSurfacePropertiesKey: [CFString: Any](),
            kCVPixelBufferCGBitmapContextCompatibilityKey: true,
        ]
        let status = CVPixelBufferCreate(
            kCFAllocatorDefault, width, height, kCVPixelFormatType_32BGRA, attributes as CFDictionary, &made
        )
        guard status == kCVReturnSuccess, let buffer = made else {
            LightairCameraSpec.log.error("placeholder buffer failed (\(status))")
            return nil
        }

        CVPixelBufferLockBaseAddress(buffer, [])
        defer { CVPixelBufferUnlockBaseAddress(buffer, []) }
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(
                  data: CVPixelBufferGetBaseAddress(buffer),
                  width: width,
                  height: height,
                  bitsPerComponent: 8,
                  bytesPerRow: CVPixelBufferGetBytesPerRow(buffer),
                  space: space,
                  bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue
              )
        else {
            LightairCameraSpec.log.error("placeholder drawing context failed")
            return nil
        }

        let canvas = CGRect(x: 0, y: 0, width: width, height: height)
        context.setFillColor(CGColor(srgbRed: 0.05, green: 0.05, blue: 0.07, alpha: 1))
        context.fill(canvas)
        if let image = loadImage() {
            context.interpolationQuality = .high
            context.draw(image, in: fit(CGSize(width: image.width, height: image.height), in: canvas))
        } else {
            LightairCameraSpec.log.error("placeholder.png is missing or unreadable; showing a plain picture")
        }

        CVBufferSetAttachment(
            buffer, kCVImageBufferColorPrimariesKey, kCVImageBufferColorPrimaries_ITU_R_709_2, .shouldPropagate
        )
        CVBufferSetAttachment(
            buffer, kCVImageBufferTransferFunctionKey, kCVImageBufferTransferFunction_sRGB, .shouldPropagate
        )
        return buffer
    }

    private static func loadImage() -> CGImage? {
        guard let url = Bundle.main.url(forResource: "placeholder", withExtension: "png"),
              let source = CGImageSourceCreateWithURL(url as CFURL, nil)
        else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    /// The largest rectangle of `size`'s shape centred in `bounds`.
    private static func fit(_ size: CGSize, in bounds: CGRect) -> CGRect {
        guard size.width > 0, size.height > 0 else { return bounds }
        let scale = min(bounds.width / size.width, bounds.height / size.height)
        let fitted = CGSize(width: size.width * scale, height: size.height * scale)
        return CGRect(
            x: bounds.midX - fitted.width / 2,
            y: bounds.midY - fitted.height / 2,
            width: fitted.width,
            height: fitted.height
        )
    }
}
