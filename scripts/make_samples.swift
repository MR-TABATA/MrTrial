// 見本データ（core/samples/）を作り直す。中身は、この道具のために書いた架空の文章と表。
// 使い方: swift scripts/make_samples.swift core/samples
import AppKit

let out = URL(fileURLWithPath: CommandLine.arguments[1])
let lines = ["MrTrial sample document", "見本の文書です。", "Invoice No. 1024", "apple  3  360 JPY", "banana 5  250 JPY", "total     610 JPY"]
try (lines.joined(separator: "\n") + "\n").write(to: out.appendingPathComponent("sample.txt"), atomically: true, encoding: .utf8)
try "item,quantity,price\napple,3,360\nbanana,5,250\n".write(to: out.appendingPathComponent("sample.csv"), atomically: true, encoding: .utf8)

let size = NSSize(width: 600, height: 400)
func draw() {
    NSColor.white.setFill()
    NSRect(origin: .zero, size: size).fill()
    for (i, line) in lines.enumerated() {
        (line as NSString).draw(at: NSPoint(x: 40, y: size.height - 70 - CGFloat(i) * 46),
                                withAttributes: [.font: NSFont.systemFont(ofSize: 28), .foregroundColor: NSColor.black])
    }
}

let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size.width), pixelsHigh: Int(size.height), bitsPerSample: 8,
                           samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
draw()
NSGraphicsContext.current = nil
try rep.representation(using: .png, properties: [:])!.write(to: out.appendingPathComponent("sample.png"))

var box = CGRect(origin: .zero, size: size)
let pdf = CGContext(out.appendingPathComponent("sample.pdf") as CFURL, mediaBox: &box, nil)!
pdf.beginPDFPage(nil)
NSGraphicsContext.current = NSGraphicsContext(cgContext: pdf, flipped: false)
draw()
NSGraphicsContext.current = nil
pdf.endPDFPage()
pdf.closePDF()
