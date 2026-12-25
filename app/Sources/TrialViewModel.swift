import SwiftUI
import AppKit

/// 評価の確認（モーダル）。LLM を呼ぶ前の、唯一の確認
struct EvalSheet: Identifiable {
    let item: TrialListItem
    let summary: String
    /// 評価の深さ（1＝README が中心、2＝設定・説明のファイルも読む）
    var depth: Int = 1
    var running: Bool = false
    var id: Int { item.item_id }
}

/// 試用の画面の状態を、1 か所に集める（設計: ui-design.md §8）
final class TrialViewModel: ObservableObject {
    @Published var list: TrialList?
    @Published var selectedId: Int?
    @Published var detail: TrialDetail?
    @Published var urlText = ""
    @Published var addRejected: [String] = []   // 登録できなかった入力と理由（赤）
    @Published var addNotes: [String] = []      // 登録の結果の補足（既存を使った・戻した）
    @Published var busy: String?          // 取得・外す・登録の実行中の表示
    @Published var banner: String?        // 失敗（赤い帯）
    @Published var bannerFull: String?    // 失敗の全文（「詳しく」）
    @Published var showBannerFull = false
    @Published var loading = false
    @Published var coreProblem: String?   // core が使えないとき
    @Published var evalSheet: EvalSheet?
    @Published var copiedKey: String?
    /// 「コンテナでサーバー起動…」の入力欄（開いている入れ方の行）
    struct ServeDraft: Equatable {
        var itemId: Int
        var index: Int
        var portText = ""
        var argsText = ""
    }
    @Published var serveDraft: ServeDraft?
    /// 外向きの通信を開ける道具を、どこまで押したか（入れ方の行・見本の行ごと）。**覚えない**: 端末を開いたら、品目を選び直したら、消える
    /// （前の実行で開けたものが、気づかないまま次の実行でも開いている、ということを避ける）
    /// 入れ方の実行で開ける道具。そのコマンドから決める。画面の表示・起動・コピーは、すべてこれを使う
    func planAllow(item: TrialListItem, index: Int) -> [String] {
        guard let d = detail, d.item.item_id == item.item_id, let e = d.evaluation?.plan.first(where: { $0.index == index }) else { return [] }
        return TrialRules.planTools(command: e.command, available: (d.egress_tools ?? []).map(\.name))
    }
    /// 追加パネル（登録と検索）
    @Published var showAdd = false
    /// 検索語入り（似たもの）で開いたか。開いたときから、結果を出せる大きさにする
    private(set) var addOpenedForSearch = false
    /// 追加パネルを、結果を出せる大きさにするか。登録だけなら、小さいまま
    var addPanelExpanded: Bool { addOpenedForSearch || searching || searchResults != nil }
    @Published var searching = false
    @Published var searchResults: [TrialSearchResult.Hit]?
    @Published var searchError: String?
    /// 検索の結果で、README を開いている行
    @Published var preview: Preview?
    struct Preview: Equatable {
        enum State: Equatable { case loading, loaded(String?), failed(String) }
        let hit: String
        var state: State
    }
    /// 読んだ README（同じ行を、もう一度取りに行かない。GitHub の回数に上限がある）
    private var previewCache: [String: String?] = [:]
    /// 翻訳中の品目（同時に 1 件だけ）と、その中断
    @Published var translatingItem: Int?
    private var cancelTranslate: (() -> Void)?
    private var translationCancelled = false
    /// 訳す先（Mac の言語）。試験では差し替える
    var readmeLang = TrialRules.translationLang(Locale.preferredLanguages.first ?? "en")
    /// 詳細のタブ
    enum DetailTab: Hashable { case overview, readme, runs, reviews }
    @Published var detailTab: DetailTab = .overview

    /// API キーの画面と、登録の状態
    @Published var showAPIKey = false
    @Published private(set) var hasAPIKey = false
    @Published var apiKeyError: String?
    /// 登録が無い（このままでは、LLM を呼べない）
    var needsAPIKey: Bool { !hasAPIKey }

    private let core: CoreRunning
    private let keys: APIKeyStore
    private let dbPath: String?
    private let opener: (URL) -> Bool
    private let isExecutable: (String) -> Bool

    /// 既定は、本物（core・環境変数の置き場・端末を開く）。試験では、全部差し替える
    init(core: CoreRunning = CoreRunner.shared,
         dbPath: String? = ProcessInfo.processInfo.environment["MRTRIAL_DB"],
         opener: @escaping (URL) -> Bool = { NSWorkspace.shared.open($0) },
         isExecutable: @escaping (String) -> Bool = { FileManager.default.isExecutableFile(atPath: $0) },
         keys: APIKeyStore = KeychainAPIKeyStore()) {
        self.keys = keys
        self.hasAPIKey = keys.exists()
        self.core = core
        self.dbPath = (dbPath?.isEmpty ?? true) ? nil : dbPath
        self.opener = opener
        self.isExecutable = isExecutable
    }

    /// 記録の置き場を差し替える（試験・見せる用）。未指定なら、既定（~/.mrtrial/try.db）
    private var dbArgs: [String] { dbPath.map { ["--db", $0] } ?? [] }
    var dbNote: String? { dbPath }
    private func args(_ rest: [String]) -> [String] { dbArgs + rest }

    // MARK: API キー

    func openAPIKey() {
        apiKeyError = nil
        hasAPIKey = keys.exists()
        showAPIKey = true
    }

    /// 登録と更新。成功したら true
    @discardableResult
    func saveAPIKey(_ input: String) -> Bool {
        do {
            try keys.save(APIKeyRules.validate(input))
            apiKeyError = nil
            hasAPIKey = keys.exists()
            return true
        } catch {
            apiKeyError = error.localizedDescription
            return false
        }
    }

    func deleteAPIKey() {
        do {
            try keys.delete()
            apiKeyError = nil
        } catch {
            apiKeyError = error.localizedDescription
        }
        hasAPIKey = keys.exists()
    }

    var selected: TrialListItem? { list?.items.first { $0.item_id == selectedId } }
    var urls: [String] { TrialRules.inputTokens(urlText) }
    var isBusy: Bool { busy != nil || evalSheet?.running == true }

    // MARK: 読み込み

    func reload(keepSelection: Bool = true) {
        loading = true
        core.run(args: args(["items"])) { [weak self] ok, out in
            guard let self = self else { return }
            self.loading = false
            guard ok else { self.coreProblem = out.isEmpty ? tr("読み込めませんでした", "Couldn't load") : out; return }
            do {
                let l = try JSONDecoder().decode(TrialList.self, from: Data(out.utf8))
                self.coreProblem = nil
                self.list = l
                if let sel = self.selectedId, l.items.contains(where: { $0.item_id == sel }) {
                    if keepSelection { self.loadDetail(sel) }
                } else {
                    self.selectedId = l.items.first?.item_id
                    if let id = self.selectedId { self.loadDetail(id) } else { self.detail = nil }
                }
            } catch {
                self.coreProblem = tr("結果を読めませんでした: \(error.localizedDescription)\n\(out.prefix(400))", "Couldn't read the result: \(error.localizedDescription)\n\(out.prefix(400))")
            }
        }
    }

    func select(_ id: Int?) {
        if id != selectedId { detailTab = .overview }
        selectedId = id
        banner = nil
        guard let id = id else { detail = nil; return }
        loadDetail(id)
    }

    private func loadDetail(_ id: Int) {
        core.run(args: args(["show", String(id), "--format", "json"])) { [weak self] ok, out in
            guard let self = self, self.selectedId == id else { return }
            guard ok else {
                self.detail = nil
                self.fail(tr("詳細の取得に失敗しました（core がエラーを返しました）", "Couldn't get the details (the core returned an error)"), full: out)
                return
            }
            do {
                self.detail = try JSONDecoder().decode(TrialDetail.self, from: Data(out.utf8))
            } catch {
                self.detail = nil
                // 形式の食い違い（窓と core の版が違う、など）。理由と、受け取った内容の先頭を、全文に残す
                self.fail(tr("詳細の形式が想定と違います（窓と core の版の食い違いの可能性）", "Unexpected detail format (the app and core versions may differ)"),
                          full: tr("デコードの失敗: \(error)\n\n受け取った内容（先頭 2000 文字）:\n\(out.prefix(2000))", "Decoding failed: \(error)\n\nReceived (first 2000 characters):\n\(out.prefix(2000))"))
            }
        }
    }

    // MARK: 登録・外す（LLM も通信も使わない）

    func openAdd(query: String = "") {
        urlText = query
        addOpenedForSearch = !query.isEmpty
        addRejected = []
        addNotes = []
        searchResults = nil
        searchError = nil
        preview = nil
        banner = nil   // 前の操作の失敗は、パネルに持ち込まない
        showAdd = true
    }

    /// パネルで Return を押したとき: URL・owner/repo なら登録、言葉なら検索
    func submitAdd() {
        if TrialRules.isRegistration(urls) { add() } else { search() }
    }

    func search() {
        let q = urlText.split(whereSeparator: { $0.isWhitespace }).joined(separator: " ")
        guard !q.isEmpty, !searching else { return }
        searching = true
        searchError = nil
        addRejected = []
        addNotes = []
        preview = nil
        core.run(args: args(["search", "--query=" + q])) { [weak self] ok, out in
            guard let self = self else { return }
            self.searching = false
            guard ok, let r = try? JSONDecoder().decode(TrialSearchResult.self, from: Data(out.utf8)) else {
                self.searchResults = nil
                self.searchError = out.isEmpty ? tr("検索できませんでした", "Search failed") : out
                return
            }
            // 似たものを探すとき、選んでいる品目そのものは出さない
            let current = self.selected?.repo.lowercased()
            self.searchResults = r.items.filter { $0.repo.lowercased() != current }
        }
    }

    /// 検索の結果の行を押した: README を読む（LLM は使わない・何も保存しない）
    func showPreview(_ hit: TrialSearchResult.Hit) {
        let repo = hit.repo
        if let cached = previewCache[repo] { preview = Preview(hit: repo, state: .loaded(cached)); return }
        if preview == Preview(hit: repo, state: .loading) { return }
        preview = Preview(hit: repo, state: .loading)
        core.run(args: args(["preview", "--", repo])) { [weak self] ok, out in
            guard let self = self else { return }
            let decoded = ok ? try? JSONDecoder().decode(TrialPreview.self, from: Data(out.utf8)) : nil
            if let d = decoded { self.previewCache[repo] = .some(d.text) }
            // ほかの行に移っていたら、画面は変えない
            guard self.preview?.hit == repo else { return }
            self.preview?.state = decoded.map { .loaded($0.text) }
                ?? .failed(out.isEmpty ? tr("README を読めませんでした", "Couldn't read the README") : out)
        }
    }

    /// 検索の結果の「＋登録」。パネルは開いたまま
    func add(hit: TrialSearchResult.Hit) { register([hit.url], fromInput: false) }

    func add() { register(urls, fromInput: true) }

    private func register(_ list: [String], fromInput: Bool) {
        guard !list.isEmpty, !isBusy else { return }
        busy = tr("登録中…", "Adding…")
        addRejected = []
        addNotes = []
        let sessionArgs = self.list?.latest_session_id.map { ["--session", String($0)] } ?? []
        // 「--json」で、結果を構造化して受け取る（出力の書式に頼らない）。「--」の前に置く
        core.run(args: args(["add"] + sessionArgs + ["--json", "--"] + list)) { [weak self] ok, out in
            guard let self = self else { return }
            self.busy = nil
            guard ok, let r = try? JSONDecoder().decode(TrialAddResult.self, from: Data(out.utf8)) else {
                // 入力は、消さない。何が起きたかを、赤い帯で出す
                self.fail(tr("登録に失敗しました", "Couldn't add"), full: out)
                return
            }
            // 登録できなかった入力だけを、入力欄に残す（理由つき）。全部できたら、空になる
            if fromInput {
                self.urlText = r.rejected.map { $0.input }.joined(separator: "\n")
                if r.rejected.isEmpty { self.showAdd = false }
            }
            self.addRejected = r.rejected.map { "\($0.input)\(tr("：", ": "))\($0.reason)" }
            self.addNotes = r.added.compactMap {
                switch $0.kind {
                case "existing": return tr("\($0.repo) は、登録済みです（その行を選びました）", "\($0.repo) is already added (selected it)")
                case "restored": return tr("\($0.repo) は、外してあったものを戻しました", "\($0.repo) was restored")
                default: return nil
                }
            }
            if let first = r.added.first {
                if !fromInput {
                    // 検索の結果から足したときは、選択（似たものの元）を変えずに、印だけ付ける
                    let added = Set(r.added.map { $0.repo.lowercased() })
                    self.searchResults = self.searchResults?.map {
                        added.contains($0.repo.lowercased())
                            ? TrialSearchResult.Hit(repo: $0.repo, url: $0.url, stars: $0.stars, language: $0.language,
                                                    description: $0.description, updated_at: $0.updated_at, registered: true)
                            : $0
                    }
                    self.reload(keepSelection: false)
                    return
                }
                self.selectedId = first.item_id
                self.banner = nil
                self.reload()
            }
        }
    }

    func remove(_ item: TrialListItem) {
        guard !isBusy else { return }
        busy = tr("外しています…", "Removing…")
        core.run(args: args(["remove", String(item.item_id)])) { [weak self] ok, out in
            guard let self = self else { return }
            self.busy = nil
            if !ok {
                // 外せていない。選択と詳細は、そのまま。理由の帯を、出し続ける
                self.fail(tr("\(item.repo) を外せませんでした", "Couldn't remove \(item.repo)"), full: out)
                self.reload()
                return
            }
            if self.selectedId == item.item_id { self.selectedId = nil; self.detail = nil }
            self.reload(keepSelection: self.selectedId != nil)
        }
    }

    // MARK: 取得（GitHub API の読み取りだけ）

    /// Mac の言語の README があれば、表示用に一緒に取る
    private var readmeLangArgs: [String] { Locale.preferredLanguages.first.map { ["--readme-lang", $0] } ?? [] }

    func fetch(_ item: TrialListItem) {
        guard !isBusy else { return }
        banner = nil
        busy = tr("\(item.repo) を取得中…（GitHub から読み取ります）", "Fetching \(item.repo)… (reading from GitHub)")
        let again = TrialStatus.isFetched(item.status)
        core.run(args: args(["fetch", String(item.session_id), "--item", String(item.item_id)] + readmeLangArgs + (again ? ["--again"] : []))) { [weak self] ok, out in
            guard let self = self else { return }
            self.busy = nil
            if !ok { self.fail(tr("\(item.repo) の取得に失敗しました", "Fetching \(item.repo) failed"), full: out) }
            self.reload()
        }
    }

    // MARK: 評価（LLM を呼ぶ。確認のあとだけ）

    /// 深さの指定（一読は、今までどおり何も付けない）
    private func depthArgs(_ depth: Int) -> [String] { depth >= 2 ? ["--depth", "2"] : [] }

    /// 一読の結果から、精査（設定・説明のファイルも読む）へ進む。
    /// 精査用の取得（GitHub の読み取りだけ。LLM は呼ばない）をしてから、評価の予定を出す。LLM を呼ぶのは、予定の確認のあとだけ
    func continueToDepth2(_ item: TrialListItem, ifChanged: Bool = false) {
        guard !isBusy else { return }
        banner = nil
        busy = tr("\(item.repo) の設定・説明ファイルを取得中…（GitHub から読み取ります）", "Fetching the settings and description files of \(item.repo)… (reading from GitHub)")
        core.run(args: args(["fetch", String(item.session_id), "--item", String(item.item_id), "--depth", "2"] + readmeLangArgs + (ifChanged ? ["--if-changed"] : []))) { [weak self] ok, out in
            guard let self = self else { return }
            self.busy = nil
            if !ok {
                self.fail(tr("\(item.repo) の取得に失敗しました", "Fetching \(item.repo) failed"), full: out)
                self.reload()
                return
            }
            self.prepareEval(item, depth: 2)
        }
    }

    /// 「評価」「再評価」。精査済みの品目は、精査のまま。画面の「取り直す」は精査用のファイルを取らないので、
    /// 先にリポジトリが進んだかを確かめ、進んでいれば精査用の取得をやり直す（古いファイルで再評価しない。同じなら取り直さない）
    func reevaluate(_ item: TrialListItem) {
        let evaluation = detail?.item.item_id == item.item_id ? detail?.evaluation : nil
        if TrialRules.reevaluationDepth(isDepth2: evaluation?.isDepth2) == 2 { continueToDepth2(item, ifChanged: true) }
        else { prepareEval(item) }
    }

    /// 予定だけを出す。LLM は呼ばない
    func prepareEval(_ item: TrialListItem, depth: Int = 1) {
        guard !isBusy else { return }
        banner = nil
        busy = tr("評価の予定を作成中…", "Preparing the evaluation…")
        core.run(args: args(["eval", String(item.session_id), "--item", String(item.item_id)] + depthArgs(depth) + ["--summary-only"])) { [weak self] ok, out in
            guard let self = self else { return }
            self.busy = nil
            if ok { self.evalSheet = EvalSheet(item: item, summary: out, depth: depth) }
            else { self.fail(tr("評価の予定を作れませんでした", "Couldn't prepare the evaluation"), full: out) }
        }
    }

    /// 「評価する」を押したときだけ、LLM を呼ぶ
    func confirmEval() {
        guard var sheet = evalSheet, !sheet.running else { return }
        if needsAPIKey { evalSheet = nil; openAPIKey(); return }
        sheet.running = true
        evalSheet = sheet
        let item = sheet.item
        core.run(args: args(["eval", String(item.session_id), "--item", String(item.item_id)] + depthArgs(sheet.depth) + ["--yes"])) { [weak self] ok, out in
            guard let self = self else { return }
            self.evalSheet = nil
            if !ok { self.fail(tr("\(item.repo) の評価に失敗しました", "Evaluating \(item.repo) failed"), full: out) }
            self.reload()
        }
    }

    func cancelEvalSheet() {
        if evalSheet?.running != true { evalSheet = nil }
    }

    // MARK: その他

    private func fail(_ short: String, full: String) {
        banner = short
        bannerFull = full
    }

    /// 端末で承認して実行する: 起動用のファイル（.command）を作らせて、端末で開く。
    /// 承認は、開いた端末の中で、`try run` が求める（窓は、承認を受けない・自動化しない）
    func runInTerminal(_ item: TrialListItem, index: Int) {
        launch(item, index: index, serve: nil)
    }

    /// 見本の実行も、承認は端末で行う
    func runSampleInTerminal(_ item: TrialListItem, index: Int) {
        launch(item, index: index, serve: nil, sample: true)
    }

    func openResults(_ sample: TrialDetail.Run.Sample) {
        var isDir: ObjCBool = false
        guard let url = TrialRules.resultsFolder(sample.dir),
              FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue else {
            fail(tr("結果のフォルダがありません", "The results folder is missing"), full: sample.dir)
            return
        }
        if !opener(url) { fail(tr("結果のフォルダを開けませんでした", "Couldn't open the results folder"), full: sample.dir) }
    }

    func openServeForm(_ item: TrialListItem, index: Int) {
        var draft = ServeDraft(itemId: item.item_id, index: index)
        // 前に応答があった入力があれば、それを最初から入れる。無ければ、README のポート
        if let h = detail?.item.item_id == item.item_id ? detail?.serve_hints : nil {
            draft.portText = (h.previous?.port ?? h.ports.first).map(String.init) ?? ""
            draft.argsText = h.previous?.args ?? ""
        }
        serveDraft = draft
    }

    func cancelServeForm() { serveDraft = nil }

    /// サーバー型: 入力を検査して、端末で承認して実行する（窓は、承認しない）
    func runServeInTerminal(_ item: TrialListItem, index: Int) {
        guard let d = serveDraft, d.itemId == item.item_id, d.index == index else { return }
        switch TrialRules.parseServe(portText: d.portText, argsText: d.argsText) {
        case .invalid(let m): fail(m, full: m)
        case .ok(let s): launch(item, index: index, serve: s)
        }
    }

    /// 応答済みのサーバーを、本人が押したときだけ、既定のブラウザで開く
    func openInBrowser(_ run: TrialDetail.Run) {
        guard TrialRules.showOpenBrowser(run), let u = TrialRules.serveURL(run) else { return }
        if !opener(u) { fail(tr("ブラウザを開けませんでした", "Couldn't open the browser"), full: u.absoluteString) }
    }

    /// 本人が押したときだけ、GitHub のページを開く（GitHub 以外の URL は開かない）
    /// README を訳す（LLM を呼ぶ）。呼ぶのは、画面の確認で「訳す」を押したあとだけ
    func translate(_ item: TrialListItem) {
        guard translatingItem == nil else { return }
        if needsAPIKey { openAPIKey(); return }
        banner = nil
        translatingItem = item.item_id
        translationCancelled = false
        cancelTranslate = core.runCancellable(args: args(["translate", String(item.item_id), "--lang", readmeLang, "--yes"])) { [weak self] ok, out in
            guard let self = self else { return }
            self.translatingItem = nil
            self.cancelTranslate = nil
            if !ok && !self.translationCancelled { self.fail(tr("\(item.repo) の翻訳に失敗しました", "Translating \(item.repo) failed"), full: out) }
            if self.selectedId == item.item_id { self.loadDetail(item.item_id) }
        }
    }

    func cancelTranslation() {
        translationCancelled = true
        cancelTranslate?()
    }

    /// 本人が押したときだけ、ブラウザで検索結果を開く（窓は、通信しない・読み込まない）
    func openReviewSearch(_ item: TrialListItem, japanese: Bool) {
        guard let u = TrialRules.reviewSearchURL(repo: item.repo, japanese: japanese) else { return }
        if !opener(u) { fail(tr("ブラウザを開けませんでした", "Couldn't open the browser"), full: u.absoluteString) }
    }

    func openOnGitHub(_ item: TrialListItem) { openGitHubPage(item.url) }

    func openOnGitHub(_ hit: TrialSearchResult.Hit) { openGitHubPage(hit.url) }

    private func openGitHubPage(_ url: String) {
        guard let u = URL(string: url), u.scheme == "https", u.host == "github.com" else { return }
        if !opener(u) { fail(tr("ブラウザを開けませんでした", "Couldn't open the browser"), full: u.absoluteString) }
    }

    /// 窓が前面に戻ったとき（端末での実行が終わったあと）に、一覧と、選んでいる品目の詳細を読み直す。
    /// 一覧の「入る／動く」は実行の記録から決まるので、詳細だけ読み直すと、一覧が古いままになる。
    /// `reload` と違い、一覧を薄く表示せず（前面に戻るたびに、ちらつかない）、選択もタブも変えない。読み直せなかったら、帯で知らせる
    func refreshAll() {
        guard !isBusy, !loading else { return }
        core.run(args: args(["items"])) { [weak self] ok, out in
            guard let self = self else { return }
            guard ok else { self.fail(tr("一覧を読み直せませんでした", "Couldn't refresh the list"), full: out); return }
            do {
                let l = try JSONDecoder().decode(TrialList.self, from: Data(out.utf8))
                self.list = l
                if let sel = self.selectedId, l.items.contains(where: { $0.item_id == sel }) {
                    self.loadDetail(sel)
                } else {
                    self.selectedId = l.items.first?.item_id
                    if let id = self.selectedId { self.loadDetail(id) } else { self.detail = nil }
                }
            } catch {
                self.fail(tr("一覧を読み直せませんでした", "Couldn't refresh the list"), full: "\(error.localizedDescription)\n\(out.prefix(400))")
            }
        }
    }

    /// 選んでいる品目の詳細（実行の記録を含む）だけを読み直す
    func refreshDetail() {
        guard let id = selectedId, !isBusy else { return }
        loadDetail(id)
    }

    func openResultFile(_ sample: TrialDetail.Run.Sample, name: String) {
        guard let url = TrialRules.resultFile(sample.dir, name: name),
              (try? url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])).map({ $0.isRegularFile == true && $0.isSymbolicLink != true }) == true else {
            fail(tr("結果のファイルがありません", "The result file is missing"), full: sample.dir + "/" + name)
            return
        }
        if !opener(url) { fail(tr("結果のファイルを開けませんでした", "Couldn't open the result file"), full: url.path) }
    }

    private func launch(_ item: TrialListItem, index: Int, serve: ServeSpec?, sample: Bool = false) {
        guard !isBusy else { return }
        banner = nil
        var a = ["launch-script", String(item.item_id), "--pick", String(index)]
        let allow = planAllow(item: item, index: index)
        if !allow.isEmpty { a += ["--allow", allow.joined(separator: ",")] }
        if sample { a.append("--sample") }
        if let s = serve {
            a += ["--serve", String(s.port)]
            if !s.args.isEmpty { a.append("--serve-args=" + s.args) }
        }
        core.run(args: args(a)) { [weak self] ok, out in
            guard let self = self else { return }
            // core が作ったファイル（.command）だけを開く。想定外の出力は、開かない
            guard let path = TrialRules.launchScriptPath(ok: ok, output: out, isExecutable: self.isExecutable) else {
                self.fail(tr("端末を開く準備に失敗しました", "Couldn't prepare the Terminal"), full: out)
                return
            }
            if !self.opener(URL(fileURLWithPath: path)) {
                self.fail(tr("端末を開けませんでした", "Couldn't open the Terminal"), full: tr("開こうとしたファイル: \(path)", "File that failed to open: \(path)"))
            } else {
                self.serveDraft = nil
            }
        }
    }

    /// 承認は、端末で行う。そのためのコマンド
    func approvalCommand(item: TrialListItem, index: Int, serve: ServeSpec? = nil) -> String {
        var parts = ["mrtrial"]
        parts += dbArgs.map { $0.contains(" ") ? "'\($0)'" : $0 }
        parts += ["run", String(item.item_id), "--pick", String(index)]
        let allow = planAllow(item: item, index: index)
        if !allow.isEmpty { parts += ["--allow", allow.joined(separator: ",")] }
        if let s = serve {
            parts += ["--serve", String(s.port)]
            if !s.args.isEmpty { parts += ["--serve-args", TrialRules.shQuote(s.args)] }
        }
        return parts.joined(separator: " ")
    }

    func copy(_ text: String, key: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        copiedKey = key
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak self] in
            if self?.copiedKey == key { self?.copiedKey = nil }
        }
    }
}
