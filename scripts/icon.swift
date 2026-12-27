// Draws Rain's icon: one lit drop on wet slate, with a prompt in it.
// Usage: swift icon.swift out.png [small]
import AppKit

/// For 32 points and less: a larger drop and prompt, and no rain behind them.
let small = CommandLine.arguments.count > 2

let size = 1024.0
let space = CGColorSpace(name: CGColorSpace.sRGB)!
let context = CGContext(
    data: nil, width: Int(size), height: Int(size), bitsPerComponent: 8, bytesPerRow: 0,
    space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
func color(_ hex: Int, _ alpha: Double = 1) -> CGColor {
    CGColor(colorSpace: space, components: [
        Double(hex >> 16 & 255) / 255, Double(hex >> 8 & 255) / 255, Double(hex & 255) / 255, alpha,
    ])!
}
func fill(_ path: CGPath, _ top: Int, _ bottom: Int) {
    context.saveGState()
    context.addPath(path)
    context.clip()
    let gradient = CGGradient(colorsSpace: space, colors: [color(top), color(bottom)] as CFArray, locations: nil)!
    let box = path.boundingBox
    context.drawLinearGradient(
        gradient, start: CGPoint(x: 0, y: box.maxY), end: CGPoint(x: 0, y: box.minY), options: [])
    context.restoreGState()
}
/// A drop with its tip at the top, `height` tall, centred on `x`.
func drop(x: Double, bottom: Double, height: Double) -> CGPath {
    let r = height * 0.33
    let path = CGMutablePath()
    path.move(to: CGPoint(x: x, y: bottom + height))
    path.addCurve(
        to: CGPoint(x: x + r, y: bottom + r), control1: CGPoint(x: x + r * 0.22, y: bottom + height * 0.76),
        control2: CGPoint(x: x + r, y: bottom + height * 0.56))
    path.addArc(center: CGPoint(x: x, y: bottom + r), radius: r, startAngle: 0, endAngle: .pi, clockwise: true)
    path.addCurve(
        to: CGPoint(x: x, y: bottom + height), control1: CGPoint(x: x - r, y: bottom + height * 0.56),
        control2: CGPoint(x: x - r * 0.22, y: bottom + height * 0.76))
    path.closeSubpath()
    return path
}

// macOS icons leave a margin of 100 around an 824 square.
let tile = CGPath(
    roundedRect: CGRect(x: 100, y: 100, width: 824, height: 824), cornerWidth: 186, cornerHeight: 186, transform: nil)
context.setShadow(offset: CGSize(width: 0, height: -12), blur: 28, color: color(0x000000, 0.35))
context.addPath(tile)
context.setFillColor(color(0x12171d))
context.fillPath()
context.setShadow(offset: .zero, blur: 0, color: nil)
fill(tile, 0x2a3642, 0x0e1318)

context.saveGState()
context.addPath(tile)
context.clip()
// Rain further away.
for (x, y, length, alpha) in small ? [] : [
    (236.0, 640.0, 150.0, 0.20), (330, 300, 110, 0.15), (742, 700, 130, 0.20), (806, 420, 160, 0.16),
    (690, 210, 90, 0.14), (250, 820, 80, 0.12), (420, 830, 90, 0.14), (610, 850, 70, 0.12),
] {
    context.setStrokeColor(color(0xc9d3dc, alpha))
    context.setLineWidth(11)
    context.setLineCap(.round)
    context.move(to: CGPoint(x: x, y: y))
    context.addLine(to: CGPoint(x: x, y: y - length))
    context.strokePath()
}
let glow = CGGradient(
    colorsSpace: space, colors: [color(0x4fc3ff, 0.30), color(0x4fc3ff, 0)] as CFArray, locations: [0, 1])!
context.drawRadialGradient(
    glow, startCenter: CGPoint(x: 512, y: 440), startRadius: 0, endCenter: CGPoint(x: 512, y: 440), endRadius: 400,
    options: [])
let (bottom, height) = small ? (178.0, 690.0) : (232.0, 560.0)
// Halfway down it is 4fc3ff, the accent of the theme Rain Blue.
fill(drop(x: 512, bottom: bottom, height: height), 0x7cd4ff, 0x22b2ff)

// The prompt, in the middle of the round part.
let unit = height * 0.33 / 100
func inDrop(_ x: Double, _ y: Double) -> CGPoint {
    CGPoint(x: 512 + x * unit, y: bottom + (100 + y) * unit)
}
context.setStrokeColor(color(0x06141d))
context.setLineWidth((small ? 21 : 16) * unit)
context.setLineCap(.round)
context.setLineJoin(.round)
context.move(to: inDrop(-48, 34))
context.addLine(to: inDrop(-12, 2))
context.addLine(to: inDrop(-48, -30))
context.move(to: inDrop(8, -32))
context.addLine(to: inDrop(50, -32))
context.strokePath()
context.restoreGState()

let image = NSBitmapImageRep(cgImage: context.makeImage()!)
try image.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
