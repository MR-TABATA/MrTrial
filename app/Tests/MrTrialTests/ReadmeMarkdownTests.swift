import XCTest
@testable import MrTrial

final class ReadmeMarkdownTests: XCTestCase {
    func testBlocks() {
        let md = """
        # Title
        first line
        second line

        - one
          continued
          1. nested
        > quoted

        | a | b |
        |---|---|

        ---
        """
        XCTAssertEqual(ReadmeMarkdown.parse(md), [
            .heading(level: 1, text: "Title"),
            .paragraph("first line second line"),
            .bullet(depth: 0, marker: "・", text: "one continued"),
            .bullet(depth: 1, marker: "1.", text: "nested"),
            .quote("quoted"),
            .table([["a", "b"]]),
            .rule,
        ])
    }

    func testCodeIsKeptAsWritten() {
        let md = "```sh\n# not a heading\npip install <pkg>\n![x](y)\n```\n\n    <b>indented</b>\n\n~~~\nunclosed"
        XCTAssertEqual(ReadmeMarkdown.parse(md), [
            .code("# not a heading\npip install <pkg>\n![x](y)"),
            .code("<b>indented</b>"),
            .code("unclosed"),
        ])
    }

    func testImagesBecomeBlocksAndHTMLAndCommentsAreRemovedButPlaceholdersStay() {
        let md = "<p align=\"center\"><img alt='logo' src=\"docs/a.png\"></p>\n<!-- hidden\nstill hidden -->\n[![badge](https://example.invalid/b.svg)](https://example.invalid)\nrun <owner/repo> with `![x](y)`"
        XCTAssertEqual(ReadmeMarkdown.parse(md), [
            .images([MarkdownImage(alt: "logo", source: "docs/a.png"), MarkdownImage(alt: "badge", source: "https://example.invalid/b.svg")]),
            .paragraph("run <owner/repo> with `![x](y)`"),
        ])
    }

    func testIndentedLinesInsideAnHTMLBlockAreNotCode() {
        let md = "<p align=\"center\">\n  <a href=\"https://example.invalid\">\n    <picture>\n      <source srcset=\"d.svg\">\n      <img src=\"l.svg\" alt=\"logo\">\n    </picture>\n  </a>\n</p>\n\n    real code"
        XCTAssertEqual(ReadmeMarkdown.parse(md), [
            .images([MarkdownImage(alt: "logo", source: "l.svg")]),
            .code("real code"),
        ])
    }

    func testImageURLs() {
        func u(_ s: String) -> String? { ReadmeMarkdown.imageURL(s, repo: "o/r", sha: "abc")?.absoluteString }
        XCTAssertEqual(u("docs/a b.png"), "https://raw.githubusercontent.com/o/r/abc/docs/a%20b.png")
        XCTAssertEqual(u("./x.png?raw=1"), "https://raw.githubusercontent.com/o/r/abc/x.png")
        XCTAssertEqual(u("https://github.com/o/r/blob/main/a.png"), "https://github.com/o/r/blob/main/a.png?raw=true")
        for bad in ["http://example.com/a.png", "file:///etc/passwd", "data:image/png;base64,AA", "../secret.png",
                    "https://localhost/a.png", "https://127.0.0.1/a.png", "https://[::1]/a.png", "//example.com/a.png"] {
            XCTAssertNil(u(bad), bad)
        }
        XCTAssertTrue(ReadmeMarkdown.isGitHubHosted(URL(string: "https://user-images.githubusercontent.com/a.png")!))
        XCTAssertFalse(ReadmeMarkdown.isGitHubHosted(URL(string: "https://img.shields.io/a.svg")!))
        XCTAssertFalse(ReadmeMarkdown.isGitHubHosted(URL(string: "https://evilgithubusercontent.com/a.png")!))
    }

    func testJapaneseLinesJoinWithoutASpace() {
        XCTAssertEqual(ReadmeMarkdown.parse("日本語の\n続き"), [.paragraph("日本語の続き")])
    }

    func testInlineLinksCannotBeClicked() {
        let out = ReadmeMarkdown.inline("[open](file:///Applications) and <https://example.invalid> **bold**")
        XCTAssertFalse(out.runs.contains { $0.link != nil })
        XCTAssertTrue(String(out.characters).hasPrefix("open and "))
    }
}
