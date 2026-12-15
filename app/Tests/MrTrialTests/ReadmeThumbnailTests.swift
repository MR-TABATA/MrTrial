import XCTest
@testable import MrTrial

final class ReadmeThumbnailTests: XCTestCase {
    private func png(_ width: Int, _ height: Int) throws -> Data {
        let rep = try XCTUnwrap(NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: width, pixelsHigh: height, bitsPerSample: 8,
                                                 samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                                                 colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0))
        return try XCTUnwrap(rep.representation(using: .png, properties: [:]))
    }

    private func pixels(_ image: NSImage) throws -> (Int, Int) {
        let cg = try XCTUnwrap(image.cgImage(forProposedRect: nil, context: nil, hints: nil))
        return (cg.width, cg.height)
    }

    func testALargeImageIsKeptSmallAndCanStillBeEnlarged() throws {
        let data = try png(4000, 2000)
        let thumb = try XCTUnwrap(ReadmeThumbnail.make(data))
        let size = try pixels(thumb.image)
        XCTAssertEqual(size.0, ReadmeThumbnail.maxPixel)
        XCTAssertEqual(size.1, ReadmeThumbnail.maxPixel / 2)
        XCTAssertEqual(thumb.width, 4000, accuracy: 1)
        let full = try pixels(try XCTUnwrap(NSImage(data: thumb.data)))
        XCTAssertEqual(full.0, 4000, "拡大は、元の大きさ")
    }

    func testHighResolutionImageIsShownAtItsPointWidth() throws {
        let rep = try XCTUnwrap(NSBitmapImageRep(data: try png(200, 100)))
        rep.size = NSSize(width: 100, height: 50)   // 144dpi
        let data = try XCTUnwrap(rep.representation(using: .png, properties: [:]))
        XCTAssertEqual(try XCTUnwrap(ReadmeThumbnail.make(data)).width, 100, accuracy: 1)
    }

    func testSmallImagesAndSVGStillShowAndBrokenDataDoesNot() throws {
        XCTAssertEqual(try XCTUnwrap(ReadmeThumbnail.make(try png(90, 20))).width, 90, accuracy: 1)
        let svg = Data(#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="20"><rect width="80" height="20"/></svg>"#.utf8)
        XCTAssertEqual(try XCTUnwrap(ReadmeThumbnail.make(svg)).width, 80, accuracy: 1)
        XCTAssertNil(ReadmeThumbnail.make(Data("not an image".utf8)))
    }
}
