// Run by build_ios_app.sh on the build Mac. The icon must be opaque, and AppKit
// only draws into an opaque bitmap with a spare byte for each pixel.
import AppKit

let source = URL(fileURLWithPath: CommandLine.arguments[1])
let output = URL(fileURLWithPath: CommandLine.arguments[2])
let image = NSImage(contentsOf: source)!
let size = 1024
let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size,
                             bitsPerSample: 8, samplesPerPixel: 3, hasAlpha: false, isPlanar: false,
                             colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 32)!
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
NSColor(srgbRed: 16 / 255, green: 24 / 255, blue: 40 / 255, alpha: 1).setFill()
NSRect(x: 0, y: 0, width: CGFloat(size), height: CGFloat(size)).fill()
let scale = 820 / max(image.size.width, image.size.height)
let width = image.size.width * scale
let height = image.size.height * scale
image.draw(in: NSRect(x: (1024 - width) / 2, y: (1024 - height) / 2, width: width, height: height))
try bitmap.representation(using: .png, properties: [:])!.write(to: output)
