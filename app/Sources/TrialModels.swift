import Foundation

// `mrtrial items` / `show <id> --format json` の形（設計: ui-design.md）

struct TrialList: Decodable {
    let latest_session_id: Int?
    let items: [TrialListItem]
}

struct TrialListItem: Decodable, Identifiable, Hashable {
    let item_id: Int
    let session_id: Int
    let repo: String
    let url: String
    let status: String
    let created_at: String
    let evaluated: Bool
    let kind: String?
    let summary: String?
    let injection_level: String?
    /// 保存された評価が読めないとき、その理由（「未評価」に見せない）
    let problem: String?
    struct RunMark: Decodable, Hashable { let id: Int; let mode: String; let status: String; let ready_ms: Int? }
    /// 実行の記録（新しい順）。古い core には無い
    var runs: [RunMark]? = nil
    var id: Int { item_id }
    var injectionSuspected: Bool { (injection_level ?? "none") != "none" }
}

/// `try add --json` の結果
struct TrialAddResult: Decodable {
    struct Added: Decodable { let item_id: Int; let repo: String; let kind: String; let session_id: Int }
    struct Rejected: Decodable { let input: String; let reason: String }
    let session_id: Int?
    let added: [Added]
    let rejected: [Rejected]
}

struct TrialDetail: Decodable {
    struct Item: Decodable {
        let item_id: Int
        let session_id: Int
        let repo: String
        let url: String
        let status: String
        let created_at: String
    }
    struct Fetch: Decodable {
        struct File: Decodable { let path: String; let bytes: Int }
        struct Skipped: Decodable { let path: String; let reason: String }
        let fetched_at: String
        let ref_sha: String
        let default_branch: String
        let description: String?
        let license: String?
        let bytes: Int
        let truncated: Bool
        let files: [File]
        let skipped: [Skipped]
        let tree_truncated: Bool
    }
    struct Evaluation: Decodable {
        /// 見本で動かせるか（古い core には無い）
        struct Sample: Decodable { let ok: Bool; let install_index: Int?; let input_kind: String?; let command: String?; let reason: String? }
        let sample: Sample?
        struct Finding: Decodable { let source: String; let quote: String; let note: String }
        struct Injection: Decodable { let level: String; let findings: [Finding] }
        struct Risk: Decodable { let kind: String; let note: String; let source: String; let quote: String }
        struct Requires: Decodable { let runtimes: [String]; let services: [String]; let env_vars: [String]; let notes: [String] }
        struct Plan: Decodable, Identifiable {
            let index: Int
            let method: String
            let command: String
            let source: String
            let status: String
            let label: String
            let reasons: [String]
            let notes: [String]
            let ecosystem: String?
            let sandbox_image: String?
            var id: Int { index }
            var canRun: Bool { status == "runnable" || status == "caution" }
            // 隔離で実行できるかは、core の表（sandbox_image）だけで決める。窓に、言語の名前を直書きしない
            var runnableInSandbox: Bool { canRun && sandbox_image != nil }
        }
        let version: Int
        let created_at: String
        let model: String
        let cost_usd: Double?
        let duration_ms: Int?
        let kind: String
        let summary: String
        /// 版 1 の評価や、古い core には無い
        let features: [String]?
        let start_needs: [String]?
        let platforms: [String]?
        let injection: Injection
        let risks: [Risk]
        let requires: Requires
        let unknowns: [String]
        let plan: [Plan]
        /// 評価の深さ（1＝README が中心、2＝設定・説明のファイルも読んだ）。古い core には無い（＝1）
        let depth: Int?
        /// 評価 2 の、足すもの（スキル・コマンド・エージェント・フック・MCP サーバー）。評価 1・古い core には無い
        struct Component: Decodable, Identifiable {
            let kind: String
            let name: String
            let source: String
            var id: String { "\(kind)|\(name)|\(source)" }
        }
        let components: [Component]?
        /// 評価 1 の結果で、一覧にあるのに読んでいない設定・説明のファイル。古い core には無い
        let unread_config_files: [String]?
        var isDepth2: Bool { (depth ?? 1) >= 2 }
    }
    struct History: Decodable, Identifiable {
        let version: Int
        let created_at: String
        let ok: Bool
        let injection_level: String?
        let cost_usd: Double?
        let error: String?
        /// 評価の深さ（古い core には無い＝1）
        let depth: Int?
        var id: Int { version }
    }
    /// 隔離での実行の記録（新しい順）。サーバー型も含む
    struct Run: Decodable, Identifiable {
        /// 見本の実行の結果
        struct Sample: Decodable {
            struct File: Decodable { let name: String; let bytes: Int; let preview: String? }
            let input_kind: String
            let dir: String
            let files: [File]
            let skipped: [String]
            var copy_error: String? = nil
        }
        let sample: Sample?
        /// 外向きの通信の記録（道具のボタンを押した実行だけ。押さなかった実行は nil）
        struct Egress: Decodable {
            struct Entry: Decodable, Identifiable {
                let verdict: String   // allow / deny
                let host: String
                let port: Int
                let count: Int
                let reason: String?
                var id: String { "\(verdict)|\(host)|\(port)|\(reason ?? "")" }
            }
            let tools: [String]
            let dropped: Int
            let entries: [Entry]
            /// 次の実行で押すと、拒否したホストを開けられる道具（押していないものだけ）
            let suggest: [String]
            /// どのボタンにも無い、拒否したホスト
            let uncovered: [String]
        }
        var egress: Egress? = nil
        struct Command: Decodable, Identifiable {
            let seq: Int
            let display: String
            let exit_code: Int?
            let timed_out: Bool
            let duration_ms: Int
            let stdout_tail: String
            let stderr_tail: String
            var id: Int { seq }
        }
        let id: Int
        let status: String
        let mode: String
        let image: String
        let container: String
        let started_at: String?
        let finished_at: String?
        let cleanup: String
        let error: String?
        let published_port: Int?
        let ready_ms: Int?
        let stop_reason: String?
        let server_log_tail: String?
        let commands: [Command]
    }
    struct ServeHints: Decodable {
        struct Input: Decodable { let port: Int; let args: String }
        let previous: Input?
        let ports: [Int]
    }
    let serve_hints: ServeHints?
    /// 開けられる道具の表（宛先は core の表が唯一の根拠。古い core には無い）
    struct EgressTool: Decodable, Identifiable {
        let name: String
        let hosts: [String]
        var id: String { name }
    }
    var egress_tools: [EgressTool]? = nil
    let item: Item
    let fetch: Fetch?
    let refetched_after_evaluation: Bool
    let evaluation: Evaluation?
    let problem: String?
    let last_error: String?
    let history: [History]
    /// ルート直下の README（日本語版が先）
    struct Readme: Decodable, Identifiable {
        let path: String
        let japanese: Bool
        let text: String
        var id: String { path }
    }
    let readmes: [Readme]?
    /// 保存してある訳（今の原文に対するもの）
    struct Translation: Decodable { let path: String; let lang: String; let text: String }
    let translations: [Translation]?
    /// 「似たものを探す」の、初めの検索語
    let similar_query: String?
    var readmeList: [Readme] { readmes ?? [] }
    /// 古い core には無い（無ければ空）
    let runs: [Run]?
    var runList: [Run] { runs ?? [] }
}

enum TrialStatus {
    static func label(_ s: String) -> String {
        switch s {
        case "registered": return tr("登録済み", "Added")
        case "fetched": return tr("取得済み", "Fetched")
        case "evaluated": return tr("評価済み", "Evaluated")
        case "fetch_failed": return tr("取得失敗", "Fetch failed")
        default: return s
        }
    }
    static func isFetched(_ s: String) -> Bool { s == "fetched" || s == "evaluated" }
}

/// GitHub の検索の結果（`try search`）
/// 登録の前に読む README（`preview` の出力）
struct TrialPreview: Decodable {
    let repo: String
    /// README が無ければ nil
    let text: String?
}

struct TrialSearchResult: Decodable {
    struct Hit: Decodable, Identifiable {
        let repo: String
        let url: String
        let stars: Int
        let language: String?
        let description: String?
        let updated_at: String
        let registered: Bool
        var id: String { repo }
    }
    let items: [Hit]
}
