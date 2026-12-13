// Renders assets/icon.svg (the source) to PNG.
// Usage: swift scripts/make-icon.swift <icon.svg> <out.png> [size, default 1024]
import AppKit

let args = CommandLine.arguments
let px = args.count > 3 ? Int(args[3])! : 1024
guard let svg = NSImage(contentsOfFile: args[1]) else { fatalError("cannot read \(args[1])") }
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8,
                           samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                           colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
NSGraphicsContext.current!.imageInterpolation = .high
svg.draw(in: NSRect(x: 0, y: 0, width: px, height: px))
NSGraphicsContext.restoreGraphicsState()
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: args[2]))
