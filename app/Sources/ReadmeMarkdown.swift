import Foundation

/// README を読める形にするための、小さな解析。外から来る文章なので、表示するだけ（リンクは無効）
enum MarkdownBlock: Equatable {
    case heading(level: Int, text: String)
    case paragraph(String)
    case bullet(depth: Int, marker: String, text: String)
    case quote(String)
    case code(String)
    case table([[String]])
    case images([MarkdownImage])
    case rule
}

struct MarkdownImage: Equatable {
    let alt: String
    let source: String
}

enum ReadmeMarkdown {
    static func parse(_ source: String) -> [MarkdownBlock] {
        var blocks: [MarkdownBlock] = []
        var paragraph: [String] = []
        var table: [String] = []
        var code: [String] = []
        var fence: String?
        var indented = false
        var inComment = false
        var inHTML = false   // HTML の塊（次の空行まで）。中の字下げは、コードではない

        func flush() {
            if !paragraph.isEmpty { blocks.append(.paragraph(join(paragraph))); paragraph = [] }
            if !table.isEmpty { blocks.append(.table(rows(table))); table = [] }
        }
        func endIndented() {
            guard indented else { return }
            while code.last?.isEmpty == true { code.removeLast() }
            blocks.append(.code(code.joined(separator: "\n"))); code = []; indented = false
        }

        // CRLF のままだと行末に \r が残り、コードの終わりや空行が分からなくなる
        let unified = source.replacingOccurrences(of: "\r\n", with: "\n")
        for raw in unified.components(separatedBy: "\n") {
            let trimmedRaw = raw.trimmingCharacters(in: .whitespaces)
            if let f = fence {
                if trimmedRaw.hasPrefix(f), trimmedRaw.allSatisfy({ $0 == f.first }) {
                    blocks.append(.code(code.joined(separator: "\n"))); code = []; fence = nil
                } else {
                    code.append(raw)
                }
                continue
            }
            if indented {
                if raw.hasPrefix("    ") { code.append(String(raw.dropFirst(4))); continue }
                if trimmedRaw.isEmpty { code.append(""); continue }
                endIndented()
            }
            var line = raw
            if inComment {
                guard let end = line.range(of: "-->") else { continue }
                line = String(line[end.upperBound...]); inComment = false
            }
            let t0 = line.trimmingCharacters(in: .whitespaces)
            if t0.hasPrefix("```") || t0.hasPrefix("~~~") {
                flush(); fence = String(t0.prefix(while: { $0 == t0.first })); continue
            }
            if trimmedRaw.isEmpty { inHTML = false }
            if matches(t0, #"(?i)^</?(p|div|picture|a|h[1-6]|table|details|center|img|source|br)(\s|/|>|$)"#) { inHTML = true }
            // 空行のあとの 4 字下げは、コード（箇条書きの続きと、HTML の塊の中は除く）
            if raw.hasPrefix("    "), !trimmedRaw.isEmpty, paragraph.isEmpty, !inHTML, !isBullet(blocks.last) {
                flush(); indented = true; code = [String(raw.dropFirst(4))]; continue
            }
            while let start = line.range(of: "<!--") {
                if let end = line.range(of: "-->", range: start.upperBound..<line.endIndex) {
                    line.removeSubrange(start.lowerBound..<end.upperBound)
                } else {
                    line = String(line[..<start.lowerBound]); inComment = true
                }
            }
            let (rest, images) = takeImages(line)
            line = clean(rest)
            let t = line.trimmingCharacters(in: .whitespaces)
            if !images.isEmpty {
                // 画像は、文とは別の塊にする（続けて並ぶものは、まとめる）
                flush()
                if case .images(let prev)? = blocks.last {
                    blocks[blocks.count - 1] = .images(prev + images)
                } else {
                    blocks.append(.images(images))
                }
                if t.isEmpty { continue }
            }
            if t.isEmpty { flush(); continue }
            if matches(t, #"^\[[^\]]+\]:\s*\S+"#) { continue }   // 参照リンクの定義は出さない

            if !paragraph.isEmpty, matches(t, #"^(=+|-+)$"#) {
                let title = join(paragraph); paragraph = []
                blocks.append(.heading(level: t.hasPrefix("=") ? 1 : 2, text: title))
            } else if let m = groups(t, #"^(#{1,6})\s+(.*?)(\s+#+)?$"#) {
                flush(); blocks.append(.heading(level: m[1].count, text: m[2]))
            } else if matches(t, #"^([-*_])(\s*\1){2,}$"#) {
                flush(); blocks.append(.rule)
            } else if t.hasPrefix("|") {
                if !paragraph.isEmpty { flush() }
                table.append(t)
            } else if let m = groups(line, #"^(\s*)([-*+]|\d{1,3}[.)])\s+(.*)$"#) {
                flush()
                let marker = m[2].first?.isNumber == true ? m[2] : tr("・", "•")
                blocks.append(.bullet(depth: min(m[1].count / 2, 4), marker: marker, text: m[3]))
            } else if t.hasPrefix(">") {
                flush()
                let body = String(t.drop(while: { $0 == ">" || $0 == " " }))
                if case .quote(let prev)? = blocks.last {
                    blocks[blocks.count - 1] = .quote(join([prev, body]))
                } else {
                    blocks.append(.quote(body))
                }
            } else if paragraph.isEmpty, table.isEmpty, line.hasPrefix("  "), case .bullet(let d, let k, let prev)? = blocks.last {
                blocks[blocks.count - 1] = .bullet(depth: d, marker: k, text: join([prev, t]))
            } else {
                if !table.isEmpty { flush() }
                paragraph.append(t)
            }
        }
        if fence != nil { blocks.append(.code(code.joined(separator: "\n"))) }
        endIndented()
        flush()
        return blocks
    }

    /// 文中の装飾（太字・コードなど）だけを活かす。リンクは押せないようにする
    static func inline(_ text: String) -> AttributedString {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        guard var out = try? AttributedString(markdown: text, options: options) else { return AttributedString(text) }
        for run in out.runs where run.link != nil || run.imageURL != nil {
            out[run.range].link = nil
            out[run.range].imageURL = nil
        }
        return out
    }

    /// 行から画像（Markdown と <img>）を抜き出す。バッククォートの中は、そのまま
    private static func takeImages(_ line: String) -> (String, [MarkdownImage]) {
        var images: [MarkdownImage] = []
        var parts = line.components(separatedBy: "`")
        for i in stride(from: 0, to: parts.count, by: 2) {
            var s = replace(parts[i], #"!\[([^\]]*)\]\(\s*<?([^)\s>]+)>?[^)]*\)"#) { g in
                images.append(MarkdownImage(alt: g[1], source: g[2])); return ""
            }
            s = replace(s, #"(?i)<img\b[^<>]*>"#) { g in
                if let src = groups(g[0], #"(?i)\ssrc\s*=\s*["']([^"']+)["']"#) {
                    let alt = groups(g[0], #"(?i)\salt\s*=\s*["']([^"']*)["']"#)?[1] ?? ""
                    images.append(MarkdownImage(alt: alt, source: src[1]))
                }
                return ""
            }
            // 画像だけを包んでいたリンクは、中身が空になるので、落とす
            parts[i] = replace(s, #"\[\s*\]\([^)]*\)"#) { _ in "" }
        }
        return (parts.joined(separator: "`"), images)
    }

    /// 表の行を、升目に分ける。区切りの行（---）は落とす
    private static func rows(_ lines: [String]) -> [[String]] {
        lines.compactMap { line in
            if matches(line, #"^\|?[\s:|-]+\|?$"#) && line.contains("-") { return nil }
            var cells = line.replacingOccurrences(of: "\\|", with: "\u{1}").components(separatedBy: "|")
                .map { $0.replacingOccurrences(of: "\u{1}", with: "|").trimmingCharacters(in: .whitespaces) }
            if cells.first == "" { cells.removeFirst() }
            if cells.last == "" { cells.removeLast() }
            return cells
        }
    }

    /// 画像の場所を、取得できる URL にする。相対の場所は、取得した時の commit を指す。https 以外は、読まない
    static func imageURL(_ source: String, repo: String, sha: String) -> URL? {
        if source.contains("://") || source.hasPrefix("//") {
            guard var c = URLComponents(string: source), c.scheme == "https", let host = c.host?.lowercased(),
                  host.contains("."), host.contains(where: { $0.isLetter }), !host.hasSuffix(".local"), !host.contains(":"),
                  c.user == nil else { return nil }
            // github.com の「ファイルの画面」は、画像そのものではないので、raw を求める
            if host == "github.com", c.path.contains("/blob/") { c.queryItems = [URLQueryItem(name: "raw", value: "true")] }
            return c.url
        }
        var path = source.components(separatedBy: "?")[0].components(separatedBy: "#")[0]
        while path.hasPrefix("./") || path.hasPrefix("/") { path.removeFirst(path.hasPrefix("./") ? 2 : 1) }
        let segments = path.split(separator: "/")
        guard !segments.isEmpty, !segments.contains(".."), !path.contains(":"),
              let encoded = path.removingPercentEncoding?.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed),
              !repo.isEmpty, !sha.isEmpty else { return nil }
        return URL(string: "https://raw.githubusercontent.com/\(repo)/\(sha)/\(encoded)")
    }

    /// 押さなくても読み込んでよい画像: GitHub が配るものだけ
    static func isGitHubHosted(_ url: URL) -> Bool {
        guard let h = url.host?.lowercased() else { return false }
        return h == "github.com" || h.hasSuffix(".githubusercontent.com")
    }

    /// 行の中の画像と HTML のタグを落とす。バッククォートの中は、そのまま
    private static func clean(_ line: String) -> String {
        var parts = line.components(separatedBy: "`")
        for i in stride(from: 0, to: parts.count, by: 2) {
            var s = parts[i]
            s = replace(s, #"(?i)</?(a|b|i|p|br|hr|em|strong|div|span|img|sub|sup|kbd|pre|code|center|picture|source|video|details|summary|blockquote|h[1-6]|ul|ol|li|table|thead|tbody|tr|td|th)(\s[^<>]*)?/?>"#) { _ in "" }
            parts[i] = s
        }
        return parts.joined(separator: "`")
    }

    /// 折り返しの行をつなぐ。日本語どうしの間には、空白を入れない
    private static func join(_ lines: [String]) -> String {
        lines.reduce("") { acc, next in
            guard let a = acc.unicodeScalars.last, let b = next.unicodeScalars.first else { return acc + next }
            return acc + (a.value > 0x2E7F && b.value > 0x2E7F ? "" : " ") + next
        }
    }

    private static func isBullet(_ b: MarkdownBlock?) -> Bool {
        if case .bullet? = b { return true }
        return false
    }

    /// 同じ正規表現は、一度だけ作る（行ごとに作ると、長い README で引っかかる）
    private static let regexes = NSCache<NSString, NSRegularExpression>()

    static func regex(_ pattern: String) -> NSRegularExpression? {
        if let re = regexes.object(forKey: pattern as NSString) { return re }
        guard let re = try? NSRegularExpression(pattern: pattern) else { return nil }
        regexes.setObject(re, forKey: pattern as NSString)
        return re
    }

    private static func matches(_ s: String, _ pattern: String) -> Bool { groups(s, pattern) != nil }

    private static func groups(_ s: String, _ pattern: String) -> [String]? {
        guard let re = regex(pattern),
              let m = re.firstMatch(in: s, range: NSRange(s.startIndex..., in: s)) else { return nil }
        return (0..<m.numberOfRanges).map { Range(m.range(at: $0), in: s).map { String(s[$0]) } ?? "" }
    }

    private static func replace(_ s: String, _ pattern: String, _ body: ([String]) -> String) -> String {
        guard let re = regex(pattern) else { return s }
        var out = s
        for m in re.matches(in: s, range: NSRange(s.startIndex..., in: s)).reversed() {
            let g = (0..<m.numberOfRanges).map { Range(m.range(at: $0), in: s).map { String(s[$0]) } ?? "" }
            if let r = Range(m.range, in: out) { out.replaceSubrange(r, with: body(g)) }
        }
        return out
    }
}
