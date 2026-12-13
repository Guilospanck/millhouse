// Draws the 1280x640 GitHub social preview image (Settings > Social preview).
// Usage: swift scripts/make-social.swift <icon.png> <out.png>
import AppKit

let w = 1280, h = 640
let icon = NSImage(contentsOfFile: CommandLine.arguments[1])!
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: w, pixelsHigh: h, bitsPerSample: 8,
                           samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                           colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
NSGraphicsContext.current!.imageInterpolation = .high

let bg = NSGradient(starting: NSColor(red: 0.94, green: 0.95, blue: 0.98, alpha: 1),
                    ending: NSColor(red: 0.86, green: 0.89, blue: 0.95, alpha: 1))!
bg.draw(in: NSRect(x: 0, y: 0, width: w, height: h), angle: -90)

// icon.png has the 100 px margin of a 1024 canvas; draw it so the tile is 360 px.
let tile: CGFloat = 360, size = tile * 1024 / 824
icon.draw(in: NSRect(x: 130 - (size - tile) / 2, y: (CGFloat(h) - size) / 2, width: size, height: size))

let ink = NSColor(red: 0.11, green: 0.14, blue: 0.20, alpha: 1)
NSAttributedString(string: "millhouse", attributes: [
    .font: NSFont.systemFont(ofSize: 96, weight: .bold), .foregroundColor: ink]).draw(at: NSPoint(x: 540, y: 330))
let lines = ["Agent-first tickets: talk to Claude,", "sandboxed agents do the work."]
for (i, l) in lines.enumerated() {
    NSAttributedString(string: l, attributes: [
        .font: NSFont.systemFont(ofSize: 38, weight: .regular),
        .foregroundColor: ink.withAlphaComponent(0.75)]).draw(at: NSPoint(x: 544, y: 260 - CGFloat(i) * 52))
}
NSGraphicsContext.restoreGraphicsState()
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[2]))
