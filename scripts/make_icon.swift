// 仮のアイコンを描く（正式なアイコンができたら、置き換える）。使い方: swift make_icon.swift <出力先の .iconset>
import AppKit

let out = URL(fileURLWithPath: CommandLine.arguments[1])
try! FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)

func draw(_ px: Int) -> Data {
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8, samplesPerPixel: 4,
                               hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    let s = CGFloat(px)
    // ほかの Mr シリーズと同じ作り: 上が明るい地（水色。兄弟の lime / amber / indigo / magenta / coral / teal と重ならない色）に、太い丸端の白抜き
    let tile = NSBezierPath(roundedRect: NSRect(x: s * 0.098, y: s * 0.098, width: s * 0.804, height: s * 0.804), xRadius: s * 0.18, yRadius: s * 0.18)
    NSGraphicsContext.saveGraphicsState()
    let shadow = NSShadow()
    shadow.shadowColor = NSColor.black.withAlphaComponent(0.3)
    shadow.shadowBlurRadius = s * 0.025
    shadow.shadowOffset = NSSize(width: 0, height: -s * 0.012)
    shadow.set()
    NSColor(srgbRed: 0.10, green: 0.62, blue: 0.82, alpha: 1).setFill()
    tile.fill()
    NSGraphicsContext.restoreGraphicsState()
    NSGradient(starting: NSColor(srgbRed: 0.43, green: 0.86, blue: 0.96, alpha: 1),
               ending: NSColor(srgbRed: 0.03, green: 0.45, blue: 0.70, alpha: 1))!.draw(in: tile, angle: -90)
    NSColor.white.setStroke()
    func stroke(_ path: NSBezierPath, _ width: CGFloat) {
        path.lineWidth = s * width
        path.lineCapStyle = .round
        path.lineJoinStyle = .round
        path.stroke()
    }
    func point(_ x: CGFloat, _ y: CGFloat) -> NSPoint { NSPoint(x: s * x, y: s * y) }
    // フラスコ ＝ 「試してみる」
    let neck = NSBezierPath()
    neck.move(to: point(0.39, 0.75))
    neck.line(to: point(0.61, 0.75))
    stroke(neck, 0.062)
    let body = NSBezierPath()
    body.move(to: point(0.435, 0.75))
    body.line(to: point(0.435, 0.57))
    body.line(to: point(0.29, 0.32))
    body.curve(to: point(0.34, 0.25), controlPoint1: point(0.27, 0.28), controlPoint2: point(0.29, 0.25))
    body.line(to: point(0.66, 0.25))
    body.curve(to: point(0.71, 0.32), controlPoint1: point(0.71, 0.25), controlPoint2: point(0.73, 0.28))
    body.line(to: point(0.565, 0.57))
    body.line(to: point(0.565, 0.75))
    stroke(body, 0.062)
    let liquid = NSBezierPath()
    liquid.move(to: point(0.38, 0.42))
    liquid.line(to: point(0.62, 0.42))
    stroke(liquid, 0.055)
    NSGraphicsContext.restoreGraphicsState()
    return rep.representation(using: .png, properties: [:])!
}

for size in [16, 32, 128, 256, 512] {
    try! draw(size).write(to: out.appendingPathComponent("icon_\(size)x\(size).png"))
    try! draw(size * 2).write(to: out.appendingPathComponent("icon_\(size)x\(size)@2x.png"))
}
