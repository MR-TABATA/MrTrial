import Foundation

/// 「入るか・動くか」の根拠になる、実行の記録の要点
protocol RunOutcome {
    var id: Int { get }
    var mode: String { get }
    var status: String { get }
    var ready_ms: Int? { get }
}
extension TrialDetail.Run: RunOutcome {}
extension TrialListItem.RunMark: RunOutcome {}

/// 概要タブが答える問いの、決まった道筋の判断（LLM は使わない）
enum TrialOverview {
    /// コンテナで「入るか・動くか」。根拠は、実際の実行の記録だけ
    enum Check: Equatable {
        case yes(runId: Int)
        case failed(runId: Int)
        case untried
    }

    /// 入る: 成功した実行、応答したサーバー、または、インストールが通った見本の実行がある。無ければ、最新の終わった実行が失敗なら ×
    static func installs<R: RunOutcome>(_ runs: [R]) -> Check {
        if let r = runs.first(where: { $0.status == "ok" || $0.mode == "sample" || served($0) }) { return .yes(runId: r.id) }
        if let r = runs.first(where: { $0.status == "failed" }) { return .failed(runId: r.id) }
        return .untried
    }

    /// 動く: サーバーが応答した実行がある（今は、これしか自動で確かめられない）
    static func works<R: RunOutcome>(_ runs: [R]) -> Check {
        if let r = runs.first(where: served) { return .yes(runId: r.id) }
        if let r = runs.first(where: { $0.mode == "serve" && $0.status == "failed" }) { return .failed(runId: r.id) }
        return .untried
    }

    private static func served<R: RunOutcome>(_ r: R) -> Bool {
        r.mode == "serve" && r.ready_ms != nil && r.status != "failed"
    }

    /// 一覧の行の 2 行目。実行の記録があれば「インストール／動作」（試したほうだけ ✓ ✗）。それまでは、状態の名前
    static func listLabel(_ item: TrialListItem) -> String {
        let runs = item.runs ?? []
        guard item.status != "fetch_failed", item.evaluated || !runs.isEmpty else { return TrialStatus.label(item.status) }
        // 試したものだけに、印を付ける（未試行に「？」は付けない）。何も試していなければ、状態の名前
        func part(_ name: String, _ c: Check) -> String {
            switch c {
            case .yes: return "\(name) ✓"
            case .failed: return "\(name) ✗"
            case .untried: return name
            }
        }
        let (i, w) = (installs(runs), works(runs))
        if i == .untried && w == .untried { return TrialStatus.label(item.status) }
        return part(tr("インストール", "Install"), i) + (AppText.english ? "  " : "　") + part(tr("動作", "Run"), w)
    }

    /// そのコマンドが何をするか。決まった形だけ説明し、知らない形は、何も言わない
    static func explain(_ command: String) -> String? {
        let w = command.split(whereSeparator: { $0.isWhitespace }).map(String.init)
        func has(_ prefix: [String]) -> Bool { w.count > prefix.count && Array(w.prefix(prefix.count)) == prefix }
        if has(["uvx"]) { return tr("パッケージを PyPI から一時的に取ってきて、そのまま実行します（uvx）。", "Temporarily downloads the package from PyPI and runs it (uvx).") }
        if has(["npx"]) { return tr("パッケージを npm から一時的に取ってきて、そのまま実行します（npx）。", "Temporarily downloads the package from npm and runs it (npx).") }
        if has(["pip", "install"]) || has(["pip3", "install"]) || has(["uv", "pip", "install"])
            || has(["python", "-m", "pip", "install"]) || has(["python3", "-m", "pip", "install"]) {
            return tr("Python のパッケージを入れます。入れるだけで、起動はしません。", "Installs a Python package. It only installs; nothing is started.")
        }
        if has(["uv", "tool", "install"]) { return tr("Python の道具を、コマンドとして使えるように入れます。起動はしません。", "Installs a Python tool as a command. Nothing is started.") }
        if has(["npm", "install"]) || has(["npm", "i"]) { return tr("Node のパッケージを入れます。入れるだけで、起動はしません。", "Installs a Node package. It only installs; nothing is started.") }
        return nil
    }

    /// 最初の n 文と、残りがあるか
    static func lead(_ text: String, sentences n: Int) -> (String, Bool) {
        var count = 0
        for i in text.indices {
            let next = text.index(after: i)
            guard text[i] == "。" || (text[i] == "." && next < text.endIndex && text[next] == " ") else { continue }
            count += 1
            if count == n {
                let end = text.index(after: i)
                return (String(text[..<end]), end < text.endIndex)
            }
        }
        return (text, false)
    }

    static let riskOrder = ["install_script", "hook", "credentials", "network", "other"]

    /// コンポーネントの種類の呼び名と並び順（スキル → コマンド → エージェント → フック → MCP サーバー → その他）
    private static let componentKinds: [(kind: String, ja: String, en: String)] = [
        ("skill", "スキル", "skills"), ("command", "コマンド", "commands"), ("agent", "エージェント", "agents"),
        ("hook", "フック", "hooks"), ("mcp_server", "MCP サーバー", "MCP servers"), ("other", "その他", "other"),
    ]

    /// 見出しに出す、種類ごとの内訳。例: 「スキル 1・MCP サーバー 1」。知らない種類は「その他」に数える
    static func componentSummary(_ cs: [TrialDetail.Evaluation.Component]) -> String {
        let known = Set(componentKinds.map(\.kind))
        return componentKinds.compactMap { k in
            let n = cs.filter { k.kind == "other" ? !known.contains($0.kind) || $0.kind == "other" : $0.kind == k.kind }.count
            return n == 0 ? nil : "\(tr(k.ja, k.en)) \(n)"
        }.joined(separator: tr("・", " · "))
    }

    /// 1 件の行に出す、種類の呼び名。知らない種類は「その他」
    static func componentLabel(_ kind: String) -> String {
        switch kind {
        case "skill": return tr("スキル", "Skill")
        case "command": return tr("コマンド", "Command")
        case "agent": return tr("エージェント", "Agent")
        case "hook": return tr("フック", "Hook")
        case "mcp_server": return tr("MCP サーバー", "MCP server")
        default: return tr("その他", "Other")
        }
    }

    static func isHeavyRisk(_ kind: String) -> Bool { ["install_script", "hook", "credentials"].contains(kind) }

    static func riskLabel(_ kind: String) -> String {
        ["install_script": tr("入れる時に動く", "Runs on install"), "hook": tr("自動で動く", "Runs by itself"), "credentials": tr("認証情報", "Credentials"), "network": tr("通信", "Network"), "other": tr("その他", "Other")][kind] ?? kind
    }

    /// 重い種類から並べる（同じ種類の中は、評価の順）
    static func sortedRisks(_ risks: [TrialDetail.Evaluation.Risk]) -> [TrialDetail.Evaluation.Risk] {
        risks.enumerated().sorted {
            let a = riskOrder.firstIndex(of: $0.element.kind) ?? riskOrder.count
            let b = riskOrder.firstIndex(of: $1.element.kind) ?? riskOrder.count
            return a != b ? a < b : $0.offset < $1.offset
        }.map { $0.element }
    }
}
