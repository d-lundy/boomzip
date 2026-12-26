// Draws the app icon for every system: swift packaging/icon.swift
import AppKit

func color(_ hex: Int, _ alpha: CGFloat = 1) -> NSColor {
    let part = { (shift: Int) in CGFloat(hex >> shift & 255) / 255 }
    return NSColor(srgbRed: part(16), green: part(8), blue: part(0), alpha: alpha)
}

/// Layers that are pressed thinner and thinner, on a blue plate.
func draw(_ pixels: Int) -> Data {
    let bitmap = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels, bitsPerSample: 8,
        samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
        bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
    let context = NSGraphicsContext.current!.cgContext
    // 1024 units on each side, and y goes down.
    let scale = CGFloat(pixels) / 1024
    context.translateBy(x: 0, y: CGFloat(pixels))
    context.scaleBy(x: scale, y: -scale)
    // Edges are on whole pixels, to stay sharp in small sizes.
    let whole = { (at: CGFloat) in (at * scale).rounded() / scale }
    let edge = whole(100)
    let side = 1024 - 2 * edge
    let plate = NSBezierPath(
        roundedRect: NSRect(x: edge, y: edge, width: side, height: side), xRadius: 186, yRadius: 186
    )
    NSGradient(starting: color(0x5b9bff), ending: color(0x1f57d6))!.draw(in: plate, angle: 90)
    // Top, height and how white. The small sizes have fewer.
    let isSmall = pixels <= 32
    let layers: [(CGFloat, CGFloat, CGFloat)] =
        isSmall
        ? [(256, 192, 0.55), (512, 128, 0.8), (704, 64, 1)]
        : [(236, 176, 0.5), (456, 122, 0.68), (616, 80, 0.85), (728, 56, 1)]
    let left = whole(isSmall ? 256 : 242)
    for (top, height, white) in layers {
        if !isSmall {
            let shadow = NSShadow()
            shadow.shadowOffset = NSSize(width: 0, height: -8 * scale)
            shadow.shadowBlurRadius = 20 * scale
            shadow.shadowColor = color(0x06225f, 0.2 * white)
            shadow.set()
        }
        color(0xffffff, white).setFill()
        let radius = min(height / 2, 48)
        NSBezierPath(
            roundedRect: NSRect(
                x: left, y: whole(top), width: 1024 - 2 * left,
                height: whole(top + height) - whole(top)),
            xRadius: radius, yRadius: radius
        ).fill()
    }
    return bitmap.representation(using: .png, properties: [:])!
}

/// Windows keeps all sizes in one file: a list of them, then the pictures.
func ico(_ sizes: [Int]) -> Data {
    let pictures = sizes.map(draw)
    var file = Data()
    func add<T: FixedWidthInteger>(_ value: T) {
        withUnsafeBytes(of: value.littleEndian) { file.append(contentsOf: $0) }
    }
    [0, 1, UInt16(sizes.count)].forEach(add)
    var start = 6 + 16 * sizes.count
    for (size, picture) in zip(sizes, pictures) {
        // 0 stands for 256.
        [UInt8(size % 256), UInt8(size % 256), 0, 0].forEach(add)
        [UInt16(1), 32].forEach(add)
        [UInt32(picture.count), UInt32(start)].forEach(add)
        start += picture.count
    }
    pictures.forEach { file.append($0) }
    return file
}

let packaging = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
for size in [48, 128, 256] {
    try! draw(size).write(to: packaging.appendingPathComponent("linux/boomzip-\(size).png"))
}
try! ico([16, 32, 48, 64, 128, 256])
    .write(to: packaging.appendingPathComponent("windows/boomzip.ico"))

let folder = NSTemporaryDirectory() + "boomzip-\(getpid()).iconset"
try! FileManager.default.createDirectory(atPath: folder, withIntermediateDirectories: true)
for size in [16, 32, 128, 256] {
    try! draw(size).write(to: URL(fileURLWithPath: "\(folder)/icon_\(size)x\(size).png"))
    try! draw(size * 2).write(to: URL(fileURLWithPath: "\(folder)/icon_\(size)x\(size)@2x.png"))
}
let tool = Process()
tool.executableURL = URL(fileURLWithPath: "/usr/bin/iconutil")
tool.arguments = [
    "-c", "icns", folder, "-o", packaging.appendingPathComponent("boomzip.icns").path,
]
try! tool.run()
tool.waitUntilExit()
try! FileManager.default.removeItem(atPath: folder)
exit(tool.terminationStatus)
