import Foundation

/// core を呼ぶ口。試験では、偽物に差し替える（画面の状態の動きを、実機なしで確かめるため）
protocol CoreRunning {
    func run(args: [String], completion: @escaping (Bool, String) -> Void)
    /// 中断できる実行。返す関数を呼ぶと、Ctrl-C と同じ合図を送る
    func runCancellable(args: [String], completion: @escaping (Bool, String) -> Void) -> () -> Void
}

extension CoreRunning {
    func runCancellable(args: [String], completion: @escaping (Bool, String) -> Void) -> () -> Void {
        run(args: args, completion: completion)
        return {}
    }
}

extension CoreRunner: CoreRunning {}

/// サーバー型の指定（窓の入力を、検査したもの）
struct ServeSpec: Equatable {
    let port: Int
    let args: String
}

enum ServeParse: Equatable {
    case ok(ServeSpec)
    case invalid(String)
}

/// 画面が守るべき判断を、画面から切り離したもの（試験できるように）
enum TrialRules {
    /// 外向きの通信を開ける道具の順（core の表と同じ。押した順ではなく、この順で `--allow` に渡す）
    static let egressToolOrder = ["uvx", "pip", "npm", "github"]

    static func egressLabel(_ name: String) -> String { name == "github" ? "GitHub" : name }

    /// 押した道具を、決まった順の `--allow` の値にする。知らない名前は捨てる（core が受け付けないため）
    static func allowValue(_ selected: Set<String>) -> [String] {
        egressToolOrder.filter { selected.contains($0) }
    }

    /// 入れ方のコマンドが使う道具。分からなければ nil
    static func hintTool(forCommand command: String) -> String? {
        let w = command.split(whereSeparator: { $0.isWhitespace }).map(String.init)
        switch w.first ?? "" {
        case "pip", "pip3": return "pip"
        case "python", "python3": return w.count >= 3 && w[1] == "-m" && w[2] == "pip" ? "pip" : nil
        case "uv": return w.count >= 2 && w[1] == "pip" ? "pip" : "uvx"
        case "uvx": return "uvx"
        case "npm", "npx": return "npm"
        default: return nil
        }
    }

    /// コマンドが GitHub から取るか: `github.com` の URL か、`github:` の指定。名前に github を含むだけ（`server-github` など）は違う
    static func fetchesFromGitHub(_ command: String) -> Bool {
        command.lowercased().range(of: #"(^|[\s"'=/@+])github\.com($|[/:\s"'#?])|(^|[\s"'=@])github:"#, options: .regularExpression) != nil
    }

    /// 見本の「動かす段」で PyPI が開いたままになるか（core の決まりと同じ: 動かすコマンドそのものが uvx のとき）
    static func keepsPyPIInRun(opened: [String], command: String) -> Bool {
        opened.contains("uvx") && (command.hasPrefix("uvx ") || command.hasPrefix("uv tool run "))
    }

    /// 再評価の深さ。精査済みなら 2、一読か未評価なら 1
    static func reevaluationDepth(isDepth2: Bool?) -> Int { isDepth2 == true ? 2 : 1 }

    /// 入れ方の実行で通信を開ける道具。コマンドから決める（選ばせない）。GitHub は、コマンドが GitHub から取るか、
    /// 先にリポジトリを取る docker build / compose のとき。core の表に無い道具は入れない
    static func planTools(command: String, available: [String]) -> [String] {
        let w = command.lowercased().split(whereSeparator: { $0.isWhitespace }).map(String.init)
        var t = Set([hintTool(forCommand: command)].compactMap { $0 })
        if fetchesFromGitHub(command) || (w.first == "docker" && w.dropFirst().contains { $0 == "build" || $0 == "compose" }) { t.insert("github") }
        return egressToolOrder.filter { t.contains($0) && available.contains($0) }
    }

    /// 「コンテナで実行…」のボタンを出すか。隔離で実行できれば出す。
    /// injection の疑いがあっても出す（怪しいものを試すためのコンテナ）。警告は、窓と、端末の承認の画面に出る
    static func showRunButton(runnableInSandbox: Bool) -> Bool {
        runnableInSandbox
    }

    /// 入れるだけで終わるコマンドか（サーバーとして起動しても、返事は来ない）。知らない形は false（ボタンを隠さない）
    static func installsOnly(_ command: String) -> Bool {
        let w = command.split(whereSeparator: { $0.isWhitespace }).map(String.init)
        let prefixes = ["pip install", "pip3 install", "uv pip install", "python -m pip install", "python3 -m pip install",
                        "uv tool install", "uv add", "npm install", "npm i", "npm ci", "pnpm install", "pnpm i", "pnpm add",
                        "yarn add", "yarn global add", "cargo install", "go install", "gem install", "docker pull", "docker build"]
        return prefixes.contains { p in
            let q = p.split(separator: " ").map(String.init)
            return w.count >= q.count && Array(w.prefix(q.count)) == q
        }
    }

    /// 「コンテナでサーバー起動…」のボタンを出すか。隔離で実行でき、かつ、入れるだけのコマンドではないとき
    static func showServeButton(runnableInSandbox: Bool, command: String) -> Bool {
        runnableInSandbox && !installsOnly(command)
    }

    /// 開いてよい結果フォルダか（core が作る `…/sample-runs/<番号>/results` だけ）
    static func resultsFolder(_ dir: String) -> URL? {
        let url = URL(fileURLWithPath: dir).standardizedFileURL
        let parts = url.pathComponents
        guard dir.hasPrefix("/"), url.path == dir, parts.count >= 4, parts.last == "results",
              Int(parts[parts.count - 2]) != nil, parts[parts.count - 3] == "sample-runs" else { return nil }
        return url
    }

    /// 概要に出すのは、いちばん新しい見本の実行だけ（実行の記録は、新しい順）。
    /// 前の実行の結果を、今回の結果に見せない
    static func latestSampleRun(_ runs: [TrialDetail.Run]) -> TrialDetail.Run? {
        runs.first { $0.sample != nil || $0.mode == "sample" }
    }

    /// 開いてよい結果ファイルか: 結果フォルダの直下で、core が写す種類だけ
    static func resultFile(_ dir: String, name: String) -> URL? {
        let allowed = ["txt", "md", "json", "csv", "png", "jpg", "jpeg", "gif", "pdf"]
        guard let folder = resultsFolder(dir), !name.contains("/"), !name.hasPrefix("."),
              allowed.contains((name as NSString).pathExtension.lowercased()) else { return nil }
        return folder.appendingPathComponent(name)
    }

    /// 左の一覧の幅。覚えた幅（0 は、まだ動かしていない）を、窓に収まる範囲にする（詳細の幅を残す）
    static func listWidth(stored: CGFloat, initial: CGFloat, total: CGFloat) -> CGFloat {
        let upper = max(220, min(600, total - 460))
        return min(max(stored > 0 ? stored : initial, 220), upper)
    }

    /// 追加パネルの入力を、単語に分ける。Claude Code のプラグインの行
    /// （`/plugin marketplace add owner/repo`・`claude plugin marketplace add …`）は、その取得元だけにする。
    /// `install` の行は、取得元が分からないので捨てる
    static func inputTokens(_ text: String) -> [String] {
        text.split(whereSeparator: \.isNewline).flatMap { line -> [String] in
            let words = line.split(whereSeparator: { $0.isWhitespace || $0 == "," }).map(String.init)
            guard let command = pluginCommand(words) else { return words }
            guard command.starts(with: ["marketplace", "add"]), command.count > 2 else { return [] }
            return [String(command[2].prefix(while: { $0 != "#" }))]
        }
    }

    /// プラグインの行なら、`/plugin`・`claude plugin` より後ろの語
    private static func pluginCommand(_ words: [String]) -> [String]? {
        var rest = words[...]
        if rest.first == "$" || rest.first == ">" { rest = rest.dropFirst() }
        if rest.first == "/plugin" { return Array(rest.dropFirst()) }
        if rest.first == "claude", ["plugin", "plugins"].contains(rest.dropFirst().first ?? "") { return Array(rest.dropFirst(2)) }
        return nil
    }

    /// `install` の行だけで、登録できるものが無い
    static func isPluginInstallOnly(_ text: String) -> Bool {
        inputTokens(text).isEmpty && text.split(whereSeparator: \.isNewline).contains {
            pluginCommand($0.split(whereSeparator: \.isWhitespace).map(String.init))?.first == "install"
        }
    }

    /// 追加パネルの入力が、登録か検索か。全部が URL か owner/repo の形なら登録（URL の良し悪しは core が判断する）
    static func isRegistration(_ tokens: [String]) -> Bool {
        !tokens.isEmpty && tokens.allSatisfy {
            $0.contains("://") || $0.hasPrefix("github.com/")
                || $0.range(of: #"^[A-Za-z0-9-]+/[A-Za-z0-9._-]+$"#, options: .regularExpression) != nil
        }
    }

    /// 訳す先の言語。中国語は字体の区別が要るので全体、ほかは言語の部分だけ
    static func translationLang(_ preferred: String) -> String {
        let primary = String(preferred.split(separator: "-").first ?? "")
        return primary == "zh" ? preferred : primary
    }

    static func languageName(_ lang: String) -> String {
        Locale(identifier: tr("ja_JP", "en_US")).localizedString(forIdentifier: lang) ?? lang
    }

    /// その言語の README か（ファイル名で判断）
    static func isLocalizedReadme(_ path: String, lang: String) -> Bool {
        let primary = String(lang.split(separator: "-").first ?? "").lowercased()
        let codes = primary == "ja" ? ["ja", "jp"] : [primary]
        let lower = path.lowercased().replacingOccurrences(of: "_", with: "-")
        return codes.contains { c in
            [".", "-"].contains { sep in lower.hasPrefix("readme\(sep)\(c).") || lower.hasPrefix("readme\(sep)\(c)-") }
        }
    }

    /// 本文が、すでにその言語で書かれているか（文字の種類で分かる、日本語・韓国語・中国語だけ判断する）
    static func isWritten(_ text: String, in lang: String) -> Bool {
        let ranges: [ClosedRange<UInt32>]
        switch lang.split(separator: "-").first.map(String.init) ?? "" {
        case "ja": ranges = [0x3040...0x30FF]
        case "ko": ranges = [0xAC00...0xD7A3]
        case "zh": ranges = [0x4E00...0x9FFF]
        default: return false
        }
        var hit = 0, letters = 0
        for u in text.unicodeScalars.prefix(20_000) where u.properties.isAlphabetic {
            letters += 1
            if ranges.contains(where: { $0.contains(u.value) }) { hit += 1 }
        }
        return letters > 0 && hit * 10 > letters   // 1 割を超えれば、その言語の文章とみなす
    }

    struct ReadmeChoices {
        let list: [TrialDetail.Readme]
        /// 訳せる原文（ボタンを出すとき）
        let translatable: TrialDetail.Readme?
    }

    /// README タブの並び: その言語の README → 保存してある訳 → 原文。どれも無ければ、訳すボタンを出す
    static func readmeChoices(_ readmes: [TrialDetail.Readme], translations: [TrialDetail.Translation], lang: String) -> ReadmeChoices {
        let en = lang.hasPrefix("en")
        let local = readmes.filter { isLocalizedReadme($0.path, lang: lang) }
        let others = readmes.filter { !isLocalizedReadme($0.path, lang: lang) }
        let source = readmes.first { $0.path.lowercased() == "readme.md" } ?? readmes.first
        let translated = translations.filter { $0.lang == lang }.map {
            TrialDetail.Readme(path: tr("\($0.path)（\(languageName(lang))に翻訳）", "\($0.path) (translated into \(languageName(lang)))"), japanese: false, text: $0.text)
        }
        let list = local + translated + others
        let needs = !en && local.isEmpty && translated.isEmpty && source.map { !isWritten($0.text, in: lang) } == true
        return ReadmeChoices(list: list, translatable: needs ? source : nil)
    }

    /// 「怪しくないか」が、何を読んだ結果か。README とライセンスのほかを読んでいなければ、はっきり言う
    static func readBasis(_ paths: [String]) -> (text: String, narrow: Bool) {
        let code = paths.filter {
            let name = ($0.split(separator: "/").last.map(String.init) ?? $0).lowercased()
            return !name.hasPrefix("readme") && !name.hasPrefix("license") && !name.hasPrefix("copying")
        }
        if code.isEmpty {
            return (tr("README などの説明だけを読んだ結果です。インストール時に何が動くかは、調べていません。", "Based only on the README and similar documents. What runs at install time has not been checked."), true)
        }
        let head = code.prefix(4).joined(separator: tr("、", ", "))
        return (tr("読んだもの: README と \(head)\(code.count > 4 ? " ほか \(code.count - 4) 件" : "")。プログラム本体は読んでいません。", "Read: README and \(head)\(code.count > 4 ? " and \(code.count - 4) more" : ""). The program's source was not read."), false)
    }

    /// Web の評判を探す検索の URL（ブラウザで開くだけ）。リポジトリ名と持ち主で絞る
    /// 評判の検索に送る検索語（リポジトリ名と持ち主の名前だけ）。画面にも、そのまま見せる
    static func reviewQuery(repo: String, japanese: Bool) -> String? {
        let parts = repo.split(separator: "/").map(String.init)
        guard parts.count == 2 else { return nil }
        return "\"\(parts[1])\" \(parts[0]) \(japanese ? "使ってみた 評判" : "review")"
    }

    static func reviewSearchURL(repo: String, japanese: Bool) -> URL? {
        guard let q = reviewQuery(repo: repo, japanese: japanese) else { return nil }
        var c = URLComponents(string: "https://www.google.com/search")
        c?.queryItems = [URLQueryItem(name: "q", value: q)]
        return c?.url
    }

    /// サーバー型の入力を検査する。ポートは 1〜65535 の数字だけ。引数は、改行などの制御文字を含まない（空は、可）
    static func parseServe(portText: String, argsText: String) -> ServeParse {
        let p = portText.trimmingCharacters(in: .whitespaces)
        guard !p.isEmpty, p.allSatisfy({ $0.isASCII && $0.isNumber }), let n = Int(p), (1...65535).contains(n) else {
            return .invalid(tr("ポートは、1〜65535 の数字で入れてください", "Enter a port from 1 to 65535"))
        }
        let a = argsText.trimmingCharacters(in: .whitespaces)
        if a.unicodeScalars.contains(where: { CharacterSet.controlCharacters.contains($0) }) {
            return .invalid(tr("足す引数に、改行などの制御文字は使えません", "Extra arguments can't contain line breaks or control characters"))
        }
        return .ok(ServeSpec(port: n, args: a))
    }

    /// 端末にコピーさせるときの、シェル用の引用（単一引用符）
    static func shQuote(_ s: String) -> String {
        "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }

    /// 実行中か（端末で進んでいる）
    static func isLive(_ r: TrialDetail.Run) -> Bool { r.status == "running" && r.finished_at == nil }

    /// サーバー型で、応答済みの実行中のときだけ、「ブラウザで開く」を出す
    static func showOpenBrowser(_ r: TrialDetail.Run) -> Bool {
        isLive(r) && r.mode == "serve" && r.ready_ms != nil && r.published_port != nil
    }

    static func serveURL(_ r: TrialDetail.Run) -> URL? {
        guard r.mode == "serve", let p = r.published_port, (1024...65535).contains(p) else { return nil }
        return URL(string: "http://127.0.0.1:\(p)/")
    }

    /// 詳細のタブ「実行の記録」の見出し。件数と、実行中の印
    static func runsTabLabel(_ runs: [TrialDetail.Run]) -> String {
        tr("実行の記録", "Runs") + (runs.isEmpty ? "" : "（\(runs.count)）") + (runs.contains(where: isLive) ? " ●" : "")
    }

    /// 実行中の実行（あれば、最新の 1 件）。詳細の上の帯に出す
    static func liveRun(_ runs: [TrialDetail.Run]) -> TrialDetail.Run? { runs.first(where: isLive) }

    /// サーバー型の 1 行の要約（公開したポート・応答までの時間・止めた理由）
    static func serveSummary(_ r: TrialDetail.Run) -> String {
        var bits: [String] = []
        if let p = r.published_port { bits.append(tr("公開: 127.0.0.1:\(p)", "Published: 127.0.0.1:\(p)")) }
        if let ms = r.ready_ms { bits.append(tr("応答まで \(String(format: "%.1f", Double(ms) / 1000)) 秒", "Replied after \(String(format: "%.1f", Double(ms) / 1000)) s")) }
        if let s = r.stop_reason { bits.append(tr("止めた理由: \(stopReasonLabel(s))", "Stopped: \(stopReasonLabel(s))")) }
        return bits.joined(separator: tr("・", " · "))
    }

    static func statusLabel(_ s: String) -> String {
        ["ok": tr("成功", "OK"), "failed": tr("失敗", "Failed"), "aborted": tr("中断", "Stopped"), "running": tr("実行中", "Running"), "approved": tr("承認済み（未開始）", "Approved (not started)")][s] ?? s
    }

    static func cleanupLabel(_ c: String) -> String {
        ["deleted": tr("片付け済み", "Cleaned up"), "leftover": tr("片付けに失敗", "Cleanup failed"), "pending": tr("片付け前", "Not cleaned yet")][c] ?? c
    }

    static func stopReasonLabel(_ s: String) -> String {
        ["user": tr("本人が止めた", "Stopped by you"), "time": tr("時間の上限", "Time limit"), "died": tr("応答しなくなった", "Stopped responding"), "start_failed": tr("起動できなかった", "Didn't start"),
         "not_ready": tr("応答しなかった", "Didn't respond"), "interrupted": tr("起動を待つ間に中断", "Interrupted while starting")][s] ?? s
    }

    /// core の時刻（UTC の ISO 8601）を、「12/12 16:15」の形にする。読めなければ、そのまま
    static func localTime(_ iso: String?, timeZone: TimeZone = .current) -> String {
        guard let iso = iso else { return "" }
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        let g = ISO8601DateFormatter()
        guard let d = f.date(from: iso) ?? g.date(from: iso) else { return iso }
        let out = DateFormatter()
        out.locale = Locale(identifier: tr("ja_JP", "en_US"))
        out.timeZone = timeZone
        out.dateFormat = "M/d HH:mm"
        return out.string(from: d)
    }

    /// `launch-script` の出力から、端末で開いてよいファイルのパスを取り出す。
    /// core が作った起動用のファイル（絶対パス・`.command`・`/mrtrial-run-` を含む・実行権限あり）だけ。それ以外は nil
    static func launchScriptPath(ok: Bool, output: String, isExecutable: (String) -> Bool) -> String? {
        let path = output.split(separator: "\n").last.map(String.init) ?? ""
        guard ok, path.hasPrefix("/"), path.hasSuffix(".command"), path.contains("/mrtrial-run-"), isExecutable(path) else {
            return nil
        }
        return path
    }
}
