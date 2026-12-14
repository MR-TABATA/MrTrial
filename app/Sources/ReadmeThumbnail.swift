import AppKit
import ImageIO

/// README の画像の見本。元の大きさに展開した画像は持たない（拡大するときだけ、`data` から作る）
struct ReadmeThumbnail {
    /// 一覧の枠（150 × 84）を、Retina で出すのに足りる大きさ
    static let maxPixel = 300

    let image: NSImage
    /// 元の画像の幅（ポイント）。小さい画像を引き伸ばさない・拡大の印を出すかの判断に使う
    let width: CGFloat
    /// 取得したままの（圧縮された）中身
    let data: Data

    static func make(_ data: Data) -> ReadmeThumbnail? {
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixel,
        ]
        if let source = CGImageSourceCreateWithData(data as CFData, nil),
           let small = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) {
            let info = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
            let pixels = info?[kCGImagePropertyPixelWidth] as? CGFloat ?? CGFloat(small.width)
            let dpi = info?[kCGImagePropertyDPIWidth] as? CGFloat ?? 72
            let width = dpi > 0 ? pixels * 72 / dpi : pixels
            return ReadmeThumbnail(image: NSImage(cgImage: small, size: NSSize(width: small.width, height: small.height)), width: width, data: data)
        }
        // SVG（バッジなど）は ImageIO で読めない。線の画像なので、そのまま持つ
        guard let image = NSImage(data: data), image.size.width > 0 else { return nil }
        return ReadmeThumbnail(image: image, width: image.size.width, data: data)
    }
}
