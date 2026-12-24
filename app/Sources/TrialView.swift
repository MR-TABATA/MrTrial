import SwiftUI

// 試用の画面: 親子 2 ペイン（左=一覧、右=詳細）。設計: ui-design.md
// この画面は、読む・選ぶ・確認する道具。実行（隔離）の承認は、端末でだけ。

struct TrialView: View {
    @StateObject private var vm = TrialViewModel()
    /// 一覧の幅（動かした値を覚える。0 は、初めの幅）
    @AppStorage("trialListWidth") private var listWidth: Double = 0

    var body: some View {
        VStack(spacing: 0) {
            // 失敗の帯は、品目を選んでいるかどうかに関係なく、常に見える場所に出す
            // （一覧が空のときの登録の失敗も、理由が読める）
            if let b = vm.banner {
                ErrorBannerView(text: b, onDetail: { vm.showBannerFull = true })
                    .padding(.horizontal, 12).padding(.top, 10)
            }
            GeometryReader { geo in
                let width = TrialRules.listWidth(stored: CGFloat(listWidth), initial: TrialTheme.appearance.listWidth, total: geo.size.width)
                HStack(spacing: 0) {
                    TrialListPane(vm: vm)
                        .frame(width: width)
                    PaneResizeHandle(width: width, set: { listWidth = Double($0) })
                    TrialDetailPane(vm: vm)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        }
        .font(.ui(13))
        .lineSpacing(TrialTheme.lineSpacing)
        .background(TrialTheme.windowSurface)
        .onAppear { vm.reload() }
        // 実行は、端末の中で進む。窓が前面に戻ったときに、実行の記録を読み直す
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in vm.refreshAll() }
        .sheet(item: $vm.evalSheet) { sheet in
            EvalConfirmView(vm: vm, sheet: sheet).font(.ui(13)).lineSpacing(TrialTheme.lineSpacing)
        }
        .sheet(isPresented: $vm.showAPIKey) {
            APIKeyView(vm: vm).font(.ui(13)).lineSpacing(TrialTheme.lineSpacing)
        }
        .onReceive(NotificationCenter.default.publisher(for: .openAPIKey)) { _ in
            // ほかのシートが出ているあいだは、重ねない
            if vm.evalSheet == nil && !vm.showAdd && !vm.showBannerFull { vm.openAPIKey() }
        }
        .sheet(isPresented: $vm.showAdd) {
            AddPanelView(vm: vm).font(.ui(13)).lineSpacing(TrialTheme.lineSpacing)
        }
        .sheet(isPresented: $vm.showBannerFull) {
            VStack(alignment: .leading, spacing: 10) {
                Text(tr("出力の全文", "Full output")).font(.ui(13, weight: .semibold))
                ScrollView {
                    Text(vm.bannerFull ?? "")
                        .font(.ui(11, design: .monospaced))
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                HStack { Spacer(); Button(tr("閉じる", "Close")) { vm.showBannerFull = false }.buttonStyle(TrialButtonStyle(tone: .secondary)) }
            }
            .padding(16)
            .frame(width: TrialTheme.scaled(640), height: TrialTheme.scaled(420))
        }
    }
}

/// 失敗の赤い帯（画面の最上部に出す）
struct ErrorBannerView: View {
    let text: String
    let onDetail: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.octagon.fill").foregroundColor(.white)
            Text(text).font(.ui(12, weight: .medium)).foregroundColor(.white)
            Spacer()
            Button(tr("詳しく", "Details"), action: onDetail)
                .buttonStyle(.plain).foregroundColor(.white).underline()
        }
        .padding(10)
        .background(RoundedRectangle(cornerRadius: TrialTheme.radiusSmall, style: .continuous).fill(TrialTheme.danger))
    }
}

// MARK: - 一覧（左）

struct TrialListPane: View {
    @ObservedObject var vm: TrialViewModel

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text(tr("試す候補", "Candidates")).font(.ui(13, weight: .semibold))
                Spacer()
                Button(action: { vm.openAPIKey() }) { Image(systemName: "key") }
                    .buttonStyle(TrialButtonStyle(tone: .quiet))
                    .help(tr("API キー（⌘,）", "API Key (⌘,)"))
                    .accessibilityLabel(tr("API キー", "API Key"))
                Button(action: { vm.openAdd() }) { Label(tr("追加", "Add"), systemImage: "plus") }
                    .buttonStyle(TrialButtonStyle(tone: .primary))
                    .keyboardShortcut("n", modifiers: .command)
                    .help(tr("登録・検索（⌘N）", "Add / search (⌘N)"))
            }
            .padding(10)
            Divider().foregroundColor(TrialTheme.subtleSeparator)
            if let problem = vm.coreProblem {
                Text(problem)
                    .font(.ui(11.5))
                    .foregroundColor(TrialTheme.danger)
                    .textSelection(.enabled)
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Spacer()
            } else if let items = vm.list?.items, !items.isEmpty {
                ScrollView {
                    LazyVStack(spacing: 2) {
                        ForEach(items) { item in row(item) }
                    }
                    .padding(8)
                }
                .opacity(vm.loading ? 0.6 : 1)
            } else {
                Text(vm.loading ? tr("読み込み中…", "Loading…") : tr("まだ何も登録されていません", "Nothing added yet"))
                    .font(.ui(12)).foregroundColor(.secondary)
                    .padding(16)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Spacer()
            }
            if let note = vm.dbNote {
                Divider().foregroundColor(TrialTheme.subtleSeparator)
                Text(tr("記録: \(note)", "Note: \(note)"))
                    .font(.ui(10, design: .monospaced))
                    .foregroundColor(.secondary)
                    .lineLimit(2).truncationMode(.middle)
                    .padding(8)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .background(TrialTheme.panelSurface)
    }

    private func row(_ item: TrialListItem) -> some View {
        HStack(spacing: 0) {
        Button(action: { vm.select(item.item_id) }) {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(item.repo)
                        .font(.ui(12.5, weight: .medium))
                        .lineLimit(1).truncationMode(.middle)
                    Text(TrialOverview.listLabel(item))
                        .font(.ui(11))
                        .foregroundColor(item.status == "fetch_failed" ? TrialTheme.danger : .secondary)
                    if item.problem != nil {
                        Text(tr("評価を読めません", "Can't read the evaluation"))
                            .font(.ui(11, weight: .medium)).foregroundColor(TrialTheme.danger)
                            .help(item.problem ?? "")
                    }
                }
                Spacer()
                if item.injectionSuspected {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundColor(item.injection_level == "low" ? TrialTheme.warning : TrialTheme.danger)
                        .help(tr("injection の疑い: \(item.injection_level ?? "")", "injection suspected: \(item.injection_level ?? "")"))
                }
            }
            .padding(.leading, 10).padding(.trailing, 4).padding(.vertical, 7)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(item.repo)\(tr("、", ", "))\(TrialOverview.listLabel(item))")
        Button(action: { vm.remove(item) }) {
            Image(systemName: "xmark").font(.ui(10, weight: .semibold)).foregroundColor(.secondary)
                .frame(width: 30, height: 30).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(vm.isBusy)
        .help(tr("一覧から外す（記録は残ります。同じものをもう一度登録すると戻ります）", "Remove from the list (the record is kept; adding it again restores it)"))
        .accessibilityLabel(tr("\(item.repo) を一覧から外す", "Remove \(item.repo) from the list"))
        }
        .background(
            RoundedRectangle(cornerRadius: TrialTheme.radiusSmall, style: .continuous)
                .fill(vm.selectedId == item.item_id ? TrialTheme.accent.opacity(0.16) : Color.clear)
        )
    }
}

/// 一覧と詳細の境目。ドラッグで幅を変える。2 回押すと、初めの幅に戻る
private struct PaneResizeHandle: View {
    let width: CGFloat
    let set: (CGFloat) -> Void
    @State private var startWidth: CGFloat?
    @State private var hovering = false

    var body: some View {
        Rectangle()
            .fill(hovering || startWidth != nil ? TrialTheme.accent : TrialTheme.subtleSeparator)
            .frame(width: hovering || startWidth != nil ? 2 : 1)
            .frame(width: 7)
            .contentShape(Rectangle())
            .onHover { inside in
                guard inside != hovering else { return }
                hovering = inside
                if inside { NSCursor.resizeLeftRight.push() } else { NSCursor.pop() }
            }
            .gesture(DragGesture(minimumDistance: 1, coordinateSpace: .global)
                .onChanged { v in
                    let start = startWidth ?? width
                    startWidth = start
                    set(start + v.translation.width)
                }
                .onEnded { _ in startWidth = nil })
            .onTapGesture(count: 2) { set(0) }
            .help(tr("ドラッグで幅を変える（2 回押すと、初めの幅）", "Drag to resize (double-click to reset)"))
    }
}

// MARK: - 詳細（右）

struct TrialDetailPane: View {
    @ObservedObject var vm: TrialViewModel
    /// 実行の記録の開き閉じ（最新の 1 件は、既定で開く。押すと反転する）
    @State private var toggledRuns: Set<Int> = []
    /// 開いている畳み（品目ごとの鍵）
    @State private var opened: Set<String> = []

    var body: some View {
        if let item = vm.selected {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    header(item)
                    if let busy = vm.busy {
                        HStack(spacing: 8) { ProgressView().controlSize(.small); Text(busy).font(.ui(12)) }
                    }
                    if let d = vm.detail, d.item.item_id == item.item_id {
                        tabBar(d)
                        if vm.detailTab == .runs {
                            // 実行の記録の中に、同じ「起動中・ブラウザで開く」があるので、帯は出さない
                            runsTab(d)
                        } else {
                            liveBand(d)
                            if vm.detailTab == .readme {
                                ReadmeView(vm: vm, item: item,
                                           choices: TrialRules.readmeChoices(d.readmeList, translations: d.translations ?? [], lang: vm.readmeLang),
                                           skipped: (d.fetch?.skipped ?? []).filter { !$0.path.contains("/") && $0.path.lowercased().hasPrefix("readme") },
                                           repo: item.repo,
                                           sha: d.fetch?.ref_sha ?? "",
                                           openOnGitHub: { vm.openOnGitHub(item) })
                                    .id(item.item_id)
                            } else if vm.detailTab == .reviews {
                                reviewsTab(item)
                            } else {
                                content(item, d)
                            }
                        }
                    }
                }
                .padding(20)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        } else {
            VStack(spacing: 6) {
                Text(tr("リポジトリを登録すると、評価できます", "Add a repository to evaluate it"))
                    .font(.ui(13)).foregroundColor(.secondary)
                Text(tr("左上の「追加」（⌘N）で、URL を貼るか、言葉で探します", "Use Add (⌘N) at the top left to paste a URL or search"))
                    .font(.ui(11.5)).foregroundColor(.secondary)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    // 操作は、ここに集める（状態と操作の表: ui-design.md §5）
    private func header(_ item: TrialListItem) -> some View {
        let fetched = TrialStatus.isFetched(item.status)
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Text(item.repo).font(.ui(17, weight: .semibold)).textSelection(.enabled)
                chip(TrialStatus.label(item.status), color: item.status == "fetch_failed" ? TrialTheme.danger : .secondary)
                Spacer()
                Button(action: { vm.fetch(item) }) {
                    Label(fetched ? tr("取り直す", "Fetch again") : tr("取得", "Fetch"), systemImage: "arrow.down.circle")
                }
                .buttonStyle(TrialButtonStyle(tone: .secondary))
                .help(tr("GitHub の API で、README・設定ファイルなどを読み取って、手元に保存します（読み取りだけ。実行はしません）", "Reads the README and setup files through the GitHub API and saves them locally (read only; nothing is run)"))
                Button(action: { vm.prepareEval(item, depth: (vm.detail?.evaluation?.isDepth2 ?? false) ? 2 : 1) }) {
                    Label(item.status == "evaluated" ? tr("再評価", "Re-evaluate") : tr("評価", "Evaluate"), systemImage: "sparkles")
                }
                .buttonStyle(TrialButtonStyle(tone: .secondary))
                .disabled(!fetched)
                .help(fetched ? tr("評価の予定を出して、確認してから、LLM を呼びます", "Shows the plan and asks before calling the LLM") : tr("先に「取得」が要ります", "Fetch first"))
                Button(action: { vm.openAdd(query: vm.detail?.similar_query ?? "") }) {
                    Label(tr("似たもの", "Similar"), systemImage: "square.on.square")
                }
                .buttonStyle(TrialButtonStyle(tone: .secondary))
                .help(tr("GitHub で似たリポジトリを探します（検索語は、直してから送れます）", "Search GitHub for similar repositories (you can edit the words first)"))
                Button(action: { vm.remove(item) }) { Label(tr("外す", "Remove"), systemImage: "trash") }
                    .buttonStyle(TrialButtonStyle(tone: .quiet))
                    .help(tr("一覧から外します（記録は残ります。同じものをもう一度登録すると戻ります）", "Removes it from the list (the record is kept; adding it again restores it)"))
            }
            Text(item.url).font(.ui(11, design: .monospaced)).foregroundColor(.secondary).textSelection(.enabled)
        }
        .disabled(vm.isBusy)
    }

    @ViewBuilder
    private func content(_ item: TrialListItem, _ d: TrialDetail) -> some View {
        if let last = d.last_error {
            errorBannerStatic(tr("直近の評価は失敗しました: \(last.isEmpty ? "（理由なし）" : last)", "The last evaluation failed: \(last.isEmpty ? "(no reason)" : last)"))
        }
        if let p = d.problem { errorBannerStatic(p) }
        if let ev = d.evaluation {
            if ev.injection.level != "none" { injectionBanner(ev) }
            if d.refetched_after_evaluation {
                note(tr("評価のあとに、取得し直しています。下の内容は、評価に使った取得のものです。", "Fetched again after this evaluation. The content below is what the evaluation used."))
            }
            whatItDoes(item, ev)
            riskSection(item, d, ev)
            containerSection(item, d, ev)
            moreSection(item, ev)
        } else if d.last_error == nil && d.problem == nil {
            if TrialStatus.isFetched(item.status) {
                note(tr("まだ評価していません。「評価」を押すと、予定を確認してから、LLM を呼びます。", "Not evaluated yet. Press Evaluate to see the plan, then call the LLM."))
            } else if item.status == "fetch_failed" {
                note(tr("取得に失敗しています。「取得」で、やり直せます。", "Fetch failed. Press Fetch to try again."))
            } else {
                note(tr("まだ取得していません。「取得」で、GitHub から README などを読み取ります（読み取りだけ）。", "Not fetched yet. Press Fetch to read the README and more from GitHub (read only)."))
            }
        }
        if let f = d.fetch { disclosure("\(item.item_id)-fetch", tr("読んだファイル（\(f.files.count)）", "Files read (\(f.files.count))")) { fetchSection(f) } }
        if !d.history.isEmpty {
            disclosure("\(item.item_id)-history", tr("評価の履歴（\(d.history.count) 版）", "Evaluation history (\(d.history.count))")) { historySection(d.history) }
        }
    }

    // MARK: タブ（概要 / README / 実行の記録）

    private func tabBar(_ d: TrialDetail) -> some View {
        TrialTabBar(selection: $vm.detailTab, items: [
            TrialTabItem(tag: TrialViewModel.DetailTab.overview, title: tr("概要", "Overview"), icon: "doc.text.magnifyingglass"),
            TrialTabItem(tag: TrialViewModel.DetailTab.readme, title: "README", icon: "book"),
            TrialTabItem(tag: TrialViewModel.DetailTab.runs, title: tr("実行の記録", "Runs"), icon: "clock.arrow.circlepath",
                             badge: d.runList.isEmpty ? nil : String(d.runList.count),
                             live: TrialRules.liveRun(d.runList) != nil,
                             accessibility: TrialRules.runsTabLabel(d.runList)),
            TrialTabItem(tag: TrialViewModel.DetailTab.reviews, title: tr("Web の評判", "Web reviews"), icon: "text.bubble"),
        ])
    }

    /// 実行中のものがあれば、概要タブの上に帯を出す
    @ViewBuilder
    private func liveBand(_ d: TrialDetail) -> some View {
        if let r = TrialRules.liveRun(d.runList) {
            HStack(spacing: 10) {
                Image(systemName: "dot.radiowaves.left.and.right").foregroundColor(TrialTheme.success).font(.ui(13, weight: .semibold))
                if r.mode == "serve", r.ready_ms != nil, let u = TrialRules.serveURL(r) {
                    Text(tr("起動中: \(u.absoluteString)", "Running: \(u.absoluteString)")).font(.ui(12, design: .monospaced)).textSelection(.enabled)
                } else {
                    Text(tr("実行 \(r.id): 実行中（端末で）", "Run \(r.id): running (in Terminal)")).font(.ui(12))
                }
                Spacer()
                if TrialRules.showOpenBrowser(r) {
                    Button(action: { vm.openInBrowser(r) }) { Label(tr("ブラウザで開く", "Open in browser"), systemImage: "safari") }
                        .buttonStyle(TrialButtonStyle(tone: .secondary))
                }
                Button(tr("記録を見る", "See record")) { vm.detailTab = .runs }.buttonStyle(TrialButtonStyle(tone: .quiet))
            }
            .padding(.vertical, 9).padding(.horizontal, 12)
            .background(
                RoundedRectangle(cornerRadius: TrialTheme.radiusMedium, style: .continuous)
                    .fill(TrialTheme.success.opacity(0.09))
                    .overlay(RoundedRectangle(cornerRadius: TrialTheme.radiusMedium, style: .continuous)
                        .strokeBorder(TrialTheme.success.opacity(0.32), lineWidth: 0.75))
            )
        }
    }

    @ViewBuilder
    private func runsTab(_ d: TrialDetail) -> some View {
        if d.runList.isEmpty {
            note(tr("まだ実行していません。「概要」の入れ方の候補から、「コンテナで実行…」などのボタンを押します。", "Not run yet. In Overview, press a button such as \"Run in container…\" on an install option."))
        } else {
            runsSection(d.runList)
        }
    }

    // MARK: サーバー型の入力欄（入れ方の行の下）

    private func serveForm(_ item: TrialListItem, _ e: TrialDetail.Evaluation.Plan, _ d: TrialViewModel.ServeDraft) -> some View {
        let parsed = TrialRules.parseServe(portText: d.portText, argsText: d.argsText)
        let portBinding = Binding(get: { vm.serveDraft?.portText ?? "" }, set: { vm.serveDraft?.portText = $0 })
        let argsBinding = Binding(get: { vm.serveDraft?.argsText ?? "" }, set: { vm.serveDraft?.argsText = $0 })
        var spec: ServeSpec?
        if case .ok(let s) = parsed { spec = s }
        let extra = spec?.args ?? d.argsText.trimmingCharacters(in: .whitespaces)
        return VStack(alignment: .leading, spacing: 8) {
            Text(tr("コンテナでサーバー起動", "Start server in container")).font(.ui(12, weight: .semibold))
            HStack(spacing: 8) {
                Text(tr("コンテナのポート", "Container port")).font(.ui(11.5)).frame(width: TrialTheme.scaled(110), alignment: .leading)
                TextField(tr("例: 8000", "e.g. 8000"), text: portBinding).textFieldStyle(.roundedBorder).frame(width: TrialTheme.scaled(110))
            }
            HStack(spacing: 8) {
                Text(tr("足す引数（任意）", "Extra arguments (optional)")).font(.ui(11.5)).frame(width: TrialTheme.scaled(110), alignment: .leading)
                TextField(tr("例: --host 0.0.0.0", "e.g. --host 0.0.0.0"), text: argsBinding).textFieldStyle(.roundedBorder)
            }
            serveCandidates(item, portBinding, argsBinding)
            note(tr("コンテナの外から届くよう、サーバーが待ち受けるアドレスを変える引数が要ることがあります（README に書いてあるとは限りません）。空白で区切ります（引用符は使えません）。", "You may need an argument that changes the listening address so it is reachable from outside the container (the README may not say). Separate with spaces (quotes are not supported)."))
            Text(tr("実行するコマンド（目安）: \(e.command)\(extra.isEmpty ? "" : " " + extra)", "Command (approximate): \(e.command)\(extra.isEmpty ? "" : " " + extra)"))
                .font(.ui(11, design: .monospaced)).textSelection(.enabled)
            if !extra.isEmpty {
                Text(tr("README のコマンドとは違います。端末の承認の画面に、実行するコマンドの全文が出ます。", "This differs from the README's command. The Terminal approval shows the full command.")).font(.ui(11, weight: .medium)).foregroundColor(TrialTheme.warning)
            }
            if case .invalid(let m) = parsed, !d.portText.isEmpty || !d.argsText.isEmpty {
                Text(m).font(.ui(11)).foregroundColor(TrialTheme.danger)
            }
            HStack(spacing: 8) {
                Button(action: { vm.runServeInTerminal(item, index: e.index) }) {
                    Label(tr("コンテナで起動（承認は端末）", "Start in container (approve in Terminal)"), systemImage: "terminal")
                }
                .buttonStyle(TrialButtonStyle(tone: .primary))
                .disabled(spec == nil || vm.isBusy)
                if let s = spec {
                    let key = "serve-\(item.item_id)-\(e.index)"
                    Button(action: { vm.copy(vm.approvalCommand(item: item, index: e.index, serve: s), key: key) }) {
                        Label(vm.copiedKey == key ? tr("コピーしました", "Copied") : tr("コマンドをコピー", "Copy command"), systemImage: vm.copiedKey == key ? "checkmark" : "doc.on.doc")
                    }
                    .buttonStyle(TrialButtonStyle(tone: .quiet))
                }
                Button(tr("やめる", "Cancel")) { vm.cancelServeForm() }.buttonStyle(TrialButtonStyle(tone: .quiet))
            }
            if let s = spec { copyPreview(vm.approvalCommand(item: item, index: e.index, serve: s)) }
        }
        .padding(10)
        .background(RoundedRectangle(cornerRadius: TrialTheme.radiusSmall, style: .continuous).fill(TrialTheme.streamSurface))
    }

    /// 入力欄に入れる候補（押すと入る）。前に成功した内容・README のポート・待ち受けを外に向ける一般的な引数
    private func serveCandidates(_ item: TrialListItem, _ port: Binding<String>, _ args: Binding<String>) -> some View {
        let hints = vm.detail?.item.item_id == item.item_id ? vm.detail?.serve_hints : nil
        func chip(_ label: String, _ action: @escaping () -> Void) -> some View {
            Button(label, action: action).buttonStyle(TrialButtonStyle(tone: .quiet))
        }
        return HStack(spacing: 6) {
            Text(tr("候補", "Suggestions")).font(.ui(11.5)).frame(width: TrialTheme.scaled(110), alignment: .leading)
            if let p = hints?.previous {
                chip(tr("前に成功: ", "Worked before: ") + "\(p.port) \(p.args)") { port.wrappedValue = String(p.port); args.wrappedValue = p.args }
            }
            ForEach((hints?.ports ?? []).filter { $0 != hints?.previous?.port }, id: \.self) { n in
                chip(tr("ポート \(n)（README）", "Port \(n) (README)")) { port.wrappedValue = String(n) }
            }
            ForEach(["--host 0.0.0.0", "--bind 0.0.0.0"], id: \.self) { a in
                chip(a) { args.wrappedValue = a }
            }
        }
    }

    // MARK: 実行の記録

    private func runsSection(_ runs: [TrialDetail.Run]) -> some View {
        section(tr("実行の記録", "Runs")) {
            HStack {
                Text(tr("実行は、端末の中で進みます。窓は、前面に戻ったときに読み直します。", "Runs happen in the Terminal. This window reloads when you return to it."))
                    .font(.ui(11.5)).foregroundColor(.secondary)
                Spacer()
                Button(action: { vm.refreshAll() }) { Label(tr("更新", "Refresh"), systemImage: "arrow.clockwise") }
                    .buttonStyle(TrialButtonStyle(tone: .quiet))
            }
            ForEach(runs) { r in runRow(r, newestId: runs.first?.id) }
        }
    }

    private func runRow(_ r: TrialDetail.Run, newestId: Int?) -> some View {
        let open = (r.id == newestId) != toggledRuns.contains(r.id)
        let bad = r.status == "failed" || r.status == "aborted" || r.cleanup == "leftover"
        return VStack(alignment: .leading, spacing: 6) {
            Button(action: { if toggledRuns.contains(r.id) { toggledRuns.remove(r.id) } else { toggledRuns.insert(r.id) } }) {
                HStack(spacing: 6) {
                    Image(systemName: open ? "chevron.down" : "chevron.right").font(.ui(10)).frame(width: 12)
                    Text(tr("実行 \(r.id)", "Run \(r.id)")).font(.ui(12, weight: .semibold))
                    chip(TrialRules.statusLabel(r.status), color: bad ? TrialTheme.danger : (r.status == "ok" ? TrialTheme.success : .secondary))
                    if r.sample != nil { chip(tr("見本", "Sample"), color: .secondary) }
                    if r.mode == "serve" { chip(tr("サーバー", "Server"), color: .secondary) }
                    Text(TrialRules.localTime(r.started_at)).font(.ui(11)).foregroundColor(.secondary)
                    Text(TrialRules.cleanupLabel(r.cleanup)).font(.ui(11))
                        .foregroundColor(r.cleanup == "leftover" ? TrialTheme.danger : .secondary)
                    Spacer()
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            if TrialRules.isLive(r) {
                HStack(spacing: 8) {
                    if r.mode == "serve", r.ready_ms != nil, let u = TrialRules.serveURL(r) {
                        Text(tr("起動中: \(u.absoluteString)", "Running: \(u.absoluteString)")).font(.ui(11.5, design: .monospaced)).textSelection(.enabled)
                    } else {
                        Text(tr("実行中（端末で）", "Running (in Terminal)")).font(.ui(11.5)).foregroundColor(.secondary)
                    }
                    if TrialRules.showOpenBrowser(r) {
                        Button(action: { vm.openInBrowser(r) }) { Label(tr("ブラウザで開く", "Open in browser"), systemImage: "safari") }
                            .buttonStyle(TrialButtonStyle(tone: .secondary))
                    }
                }
                .padding(.leading, 18)
            }
            if open { runDetail(r).padding(.leading, 18) }
        }
    }

    private func runDetail(_ r: TrialDetail.Run) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("\(r.image) / \(r.container)").font(.ui(11, design: .monospaced)).foregroundColor(.secondary).textSelection(.enabled)
            ForEach(r.commands) { c in
                VStack(alignment: .leading, spacing: 3) {
                    Text("\(c.seq + 1). \(c.display)").font(.ui(11.5, design: .monospaced)).textSelection(.enabled)
                    Text(tr("終了コード \(c.exit_code.map(String.init) ?? "なし")・\(c.duration_ms) ms\(c.timed_out ? "・時間切れ" : "")", "Exit code \(c.exit_code.map(String.init) ?? "none") · \(c.duration_ms) ms\(c.timed_out ? " · timed out" : "")"))
                        .font(.ui(11)).foregroundColor(c.exit_code == 0 && !c.timed_out ? .secondary : TrialTheme.danger)
                    if !c.stderr_tail.isEmpty { outputBox(c.stderr_tail) }
                    if !c.stdout_tail.isEmpty { outputBox(c.stdout_tail) }
                }
            }
            if let s = r.sample { sampleResult(s) }
            if r.mode == "serve" {
                let bits = TrialRules.serveSummary(r)
                if !bits.isEmpty { Text(bits).font(.ui(11.5)) }
                if let log = r.server_log_tail, !log.isEmpty {
                    Text(tr("サーバーのログ（末尾）", "Server log (tail)")).font(.ui(11)).foregroundColor(.secondary)
                    outputBox(log)
                }
            }
            if let e = r.error, !e.isEmpty {
                Text(e).font(.ui(11.5)).foregroundColor(TrialTheme.danger).textSelection(.enabled)
            }
            if let eg = r.egress { egressRecord(eg) }
            if r.cleanup == "leftover" {
                let cmd = "container delete --force \(r.container); container network delete \(r.container)"
                VStack(alignment: .leading, spacing: 4) {
                    Text(tr("⚠ コンテナまたはそのネットワーク \(r.container) が残っている可能性があります。中で動いているものが、動き続けているかもしれません。", "⚠ Container or its network \(r.container) may still exist. Whatever runs inside it may still be running."))
                        .font(.ui(11.5, weight: .medium)).foregroundColor(TrialTheme.danger)
                    HStack(spacing: 8) {
                        Text(cmd).font(.ui(11, design: .monospaced)).textSelection(.enabled)
                        let key = "leftover-\(r.id)"
                        Button(action: { vm.copy(cmd, key: key) }) {
                            Label(vm.copiedKey == key ? tr("コピーしました", "Copied") : tr("コピー", "Copy"), systemImage: vm.copiedKey == key ? "checkmark" : "doc.on.doc")
                        }
                        .buttonStyle(TrialButtonStyle(tone: .quiet))
                    }
                }
            }
        }
    }

    /// 見本の実行で、できたもの。合否は付けない（できたかは、本人が見て判断する）
    private func sampleResult(_ s: TrialDetail.Run.Sample) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                Text(tr("できたファイル（\(s.files.count) 件）", "Files produced (\(s.files.count))")).font(.ui(11.5, weight: .semibold))
                Button(action: { vm.openResults(s) }) { Label(tr("結果のフォルダを開く", "Open results folder"), systemImage: "folder") }
                    .buttonStyle(TrialButtonStyle(tone: .secondary))
            }
            if let e = s.copy_error {
                Text(tr("出力を写せませんでした（できたかどうかは、分かりません）: \(e)", "Could not copy the output (whether anything was produced is unknown): \(e)")).font(.ui(11)).foregroundColor(TrialTheme.danger)
                    .fixedSize(horizontal: false, vertical: true)
            } else if s.files.isEmpty {
                Text(tr("ファイルはできていません。上のコマンドの出力を確かめてください。", "No files were produced. Check the command output above.")).font(.ui(11)).foregroundColor(.secondary)
            }
            ForEach(s.files, id: \.name) { f in
                Text("\(f.name)（\(f.bytes) bytes）").font(.ui(11, design: .monospaced)).textSelection(.enabled)
                if let p = f.preview, !p.isEmpty { outputBox(p) }
            }
            if !s.skipped.isEmpty {
                Text(tr("安全のため写さなかったもの: \(s.skipped.joined(separator: ", "))", "Not copied for safety: \(s.skipped.joined(separator: ", "))"))
                    .font(.ui(11)).foregroundColor(TrialTheme.warning)
            }
        }
    }

    /// 見本のファイルで試す。インストールから自分でやり直す（上のカードの結果は使わない）ので、2 段の手順として並べる
    private func sampleRow(_ item: TrialListItem, _ s: TrialDetail.Evaluation.Sample, installCommand: String?, latest: TrialDetail.Run?) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            if s.ok, let index = s.install_index, let command = s.command, let install = installCommand {
                let opened = vm.planAllow(item: item, index: index)
                // 動かす段のコマンドそのものが uvx のときだけ、PyPI は開けたままになる（core の決まりと同じ）
                let keepsPyPI = opened.contains("uvx") && (command.hasPrefix("uvx ") || command.hasPrefix("uv tool run "))
                sampleStep(1, install, network: opened.map(TrialRules.egressLabel).joined(separator: " / "))
                sampleStep(2, command, network: keepsPyPI ? "PyPI" : "")
                Button(action: { vm.runSampleInTerminal(item, index: index) }) {
                    Label(tr("インストールして見本を処理…", "Install and process a sample…"), systemImage: "doc.badge.gearshape")
                }
                .buttonStyle(TrialButtonStyle(tone: .primary))
                .disabled(vm.isBusy)
            } else {
                Text(tr("試せない: \(s.reason ?? "")", "Can't try: \(s.reason ?? "")")).font(.ui(11.5)).foregroundColor(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let r = latest { latestSample(r) }
        }
    }

    /// 手順の 1 段: 番号・コマンド・その段で開ける通信先
    private func sampleStep(_ number: Int, _ command: String, network: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text("\(number)").font(.ui(11.5, weight: .semibold)).foregroundColor(.secondary)
            Text(command).font(.ui(12, design: .monospaced)).textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
            Text(tr("通信先: \(network.isEmpty ? "なし" : network)", "Network: \(network.isEmpty ? "none" : network)"))
                .font(.ui(11.5)).foregroundColor(.secondary)
        }
        .padding(10)
        .background(RoundedRectangle(cornerRadius: TrialTheme.radiusSmall, style: .continuous).fill(TrialTheme.streamSurface))
    }

    /// 直近の見本の実行: いつ・どう終わったか・できたファイル
    private func latestSample(_ r: TrialDetail.Run) -> some View {
        let ok = r.status == "ok"
        return VStack(alignment: .leading, spacing: 4) {
            Text(tr("前回の実行（\(TrialRules.localTime(r.started_at))）: \(TrialRules.statusLabel(r.status))", "Last run (\(TrialRules.localTime(r.started_at))): \(TrialRules.statusLabel(r.status))"))
                .font(.ui(11.5, weight: .medium)).foregroundColor(ok ? TrialTheme.success : (TrialRules.isLive(r) ? .secondary : TrialTheme.danger))
            if let s = r.sample {
                if let e = s.copy_error {
                    Text(tr("出力を写せませんでした: \(e)", "Could not copy the output: \(e)")).font(.ui(11)).foregroundColor(TrialTheme.danger)
                        .fixedSize(horizontal: false, vertical: true)
                } else if s.files.isEmpty {
                    Text(tr("ファイルはできていません。", "No files were produced.")).font(.ui(11)).foregroundColor(.secondary)
                } else {
                    if !ok {
                        Text(tr("途中で失敗したので、作りかけのファイルかもしれません。", "The run failed, so these files may be incomplete.")).font(.ui(11)).foregroundColor(TrialTheme.warning)
                    }
                    HStack(spacing: 8) {
                        ForEach(s.files.prefix(3), id: \.name) { f in
                            Button(action: { vm.openResultFile(s, name: f.name) }) { Label(tr("\(f.name) を開く", "Open \(f.name)"), systemImage: "doc.text") }
                                .buttonStyle(TrialButtonStyle(tone: .secondary))
                        }
                        if s.files.count > 3 {
                            Button(action: { vm.openResults(s) }) { Label(tr("全 \(s.files.count) 件のフォルダを開く", "Open the folder (\(s.files.count) files)"), systemImage: "folder") }
                                .buttonStyle(TrialButtonStyle(tone: .quiet))
                        }
                    }
                }
            }
        }
    }

    private func outputBox(_ text: String) -> some View {
        ScrollView {
            Text(text).font(.ui(11, design: .monospaced)).textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading).padding(6)
        }
        .frame(maxHeight: 140)
        .background(RoundedRectangle(cornerRadius: TrialTheme.radiusSmall, style: .continuous).fill(TrialTheme.streamSurface))
    }

    /// 入れ方の 1 件: コマンド（枠）→ 注意（橙の帯）→ 操作（通信の許可とボタン）の 3 段
    private func planRow(_ item: TrialListItem, _ e: TrialDetail.Evaluation.Plan, injectionLevel: String) -> some View {
        let key = "\(item.item_id)-\(e.index)"
        let previewKey = "preview-\(key)"
        let runButton = TrialRules.showRunButton(runnableInSandbox: e.runnableInSandbox)
        let serveButton = TrialRules.showServeButton(runnableInSandbox: e.runnableInSandbox, command: e.command)
        let source = tr("\(e.source) に書かれているコマンド", "Command written in \(e.source)")
        return VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 6) {
                HStack(alignment: .center, spacing: 8) {
                    Text(e.command)
                        .font(.ui(13, design: .monospaced)).textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .help([TrialOverview.explain(e.command), source].compactMap { $0 }.joined(separator: "\n"))
                    if e.canRun {
                        Button(action: { vm.copy(vm.approvalCommand(item: item, index: e.index), key: key); opened.insert(previewKey) }) {
                            Image(systemName: vm.copiedKey == key ? "checkmark" : "doc.on.doc")
                        }
                        .buttonStyle(TrialButtonStyle(tone: .quiet))
                        .help(tr("コマンドをコピー", "Copy command"))
                    }
                }
                if opened.contains(previewKey) { copyPreview(vm.approvalCommand(item: item, index: e.index)) }
            }
            .padding(10)
            .background(RoundedRectangle(cornerRadius: TrialTheme.radiusSmall, style: .continuous).fill(TrialTheme.streamSurface))

            cautionLines(e, injectionLevel: injectionLevel)

            if e.canRun && !e.runnableInSandbox {
                Text(tr("この入れ方は、窓から実行できません（隔離のイメージが無い言語です）", "This can't be run from here (no sandbox image for this language)"))
                    .font(.ui(11.5)).foregroundColor(.secondary)
            }
            if e.canRun {
                HStack(spacing: 8) {
                    // 入力欄を開いている間は、同じような実行ボタンを 2 つ並べない
                    if runButton && !(vm.serveDraft?.itemId == item.item_id && vm.serveDraft?.index == e.index) {
                        Button(action: { vm.runInTerminal(item, index: e.index) }) {
                            Label(tr("インストールを試す…", "Try the install…"), systemImage: "terminal")
                        }
                        .buttonStyle(TrialButtonStyle(tone: .primary))
                        .disabled(vm.isBusy)
                        .help(tr("端末を開きます。承認は、その端末で行います（y と答えたときだけ、隔離の中で実行します）", "Opens a Terminal where you approve it (runs in the sandbox only if you answer y)"))
                        if serveButton {
                            Button(action: { vm.openServeForm(item, index: e.index) }) {
                                Label(tr("サーバーとして動かす…", "Run as a server…"), systemImage: "network")
                            }
                            .buttonStyle(TrialButtonStyle(tone: .secondary))
                            .disabled(vm.isBusy)
                            .help(tr("このコマンドを、サーバーとして起動します（この Mac の 127.0.0.1 だけに公開）。ポートを入れて、端末で承認します", "Start this command as a server (published only on this Mac's 127.0.0.1). Enter the port and approve in Terminal"))
                        }
                    }
                    if e.runnableInSandbox { destinations(item, index: e.index) }
                }
            }
            if let d = vm.serveDraft, d.itemId == item.item_id, d.index == e.index, serveButton {
                serveForm(item, e, d)
            }
        }
    }

    /// 注意の帯（理由と injection の疑い）。補足（notes）は、帯にせず、小さい灰色の 1 行。帯は橙で 2 行まで（全文は、マウスを乗せると出る）。injection の疑いは、切れないように先に置く
    @ViewBuilder
    private func cautionLines(_ e: TrialDetail.Evaluation.Plan, injectionLevel: String) -> some View {
        let injection = e.runnableInSandbox && injectionLevel != "none"
        let reasons = e.reasons
        let notes = e.canRun ? e.notes.joined(separator: tr("／", " / ")) : ""
        let lines = (injection ? [tr("injection の疑い。端末の画面でコマンドを確かめてから y を", "Injection suspected. Check the command in Terminal before answering y")] : [])
            + (reasons.isEmpty ? [] : [(e.canRun ? "" : tr("実行できない: ", "Can't run: ")) + reasons.joined(separator: tr("／", " / "))])
        if !lines.isEmpty {
            let tint = e.canRun ? TrialTheme.warning : color(e.status)
            Label(lines.joined(separator: "\n"), systemImage: "exclamationmark.triangle.fill")
                .font(.ui(12, weight: .medium)).foregroundColor(tint)
                .lineLimit(2)
                .help(lines.joined(separator: "\n"))
                .padding(.horizontal, 10).padding(.vertical, 7)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: TrialTheme.radiusSmall, style: .continuous).fill(tint.opacity(0.12)))
        }
        if !notes.isEmpty {
            Text(notes).font(.ui(11)).foregroundColor(.secondary).lineLimit(2).help(notes)
        }
    }

    /// このコマンドで開ける通信先。表示だけ（選ばせない）。ホスト名は、マウスを乗せると出る
    private func destinations(_ item: TrialListItem, index: Int) -> some View {
        let names = vm.planAllow(item: item, index: index)
        let hosts = (vm.detail?.egress_tools ?? []).filter { names.contains($0.name) }.flatMap(\.hosts)
        let list = names.isEmpty ? tr("なし", "none") : names.map(TrialRules.egressLabel).joined(separator: " / ")
        return Text(tr("このコマンドでの通信先: \(list)", "Network for this command: \(list)"))
            .font(.ui(11.5)).foregroundColor(.secondary)
            .help(hosts.isEmpty ? tr("外向きの通信は、すべて閉じます", "All outbound traffic is closed") : hosts.joined(separator: " / "))
    }

    /// 実行の通信の記録（ボタンを押した実行だけ）。拒否したホストを、その場では開けない。要る通信先の名前だけを案内する
    private func egressRecord(_ eg: TrialDetail.Run.Egress) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(tr("通信の記録（開けた道具: \(eg.tools.map(TrialRules.egressLabel).joined(separator: ", "))）", "Outbound traffic (opened for: \(eg.tools.map(TrialRules.egressLabel).joined(separator: ", ")))")).font(.ui(11.5, weight: .semibold))
            if eg.entries.isEmpty { note(tr("通信はありませんでした", "There was no traffic")) }
            ForEach(eg.entries) { e in
                let allow = e.verdict == "allow"
                HStack(spacing: 6) {
                    chip(allow ? tr("許可", "Allowed") : tr("拒否", "Denied"), color: allow && e.reason == nil ? TrialTheme.success : (allow ? TrialTheme.warning : TrialTheme.danger))
                    Text("\(e.host):\(e.port) ×\(e.count)").font(.ui(11, design: .monospaced)).textSelection(.enabled)
                    if let r = e.reason { Text(allow ? tr("（つながらなかった: \(r)）", "(could not connect: \(r))") : "（\(r)）").font(.ui(11)).foregroundColor(.secondary) }
                }
            }
            if eg.dropped > 0 {
                note(tr("拒否の種類が多すぎて、新しい拒否 \(eg.dropped) 件は、記録していません", "Too many kinds of denials; \(eg.dropped) new denials were not recorded"))
            }
            if !eg.suggest.isEmpty {
                note(tr("拒否したホストには、\(eg.suggest.map(TrialRules.egressLabel).joined(separator: " / ")) の通信先が要ります。窓では開けられません（コマンドラインの --allow で指定できます）", "The denied hosts need \(eg.suggest.map(TrialRules.egressLabel).joined(separator: " / ")). The window can't open them (use --allow on the command line)"))
            }
            if !eg.uncovered.isEmpty {
                note(tr("どのボタンにも無いホスト（この版では、開ける方法がありません）: \(eg.uncovered.joined(separator: ", "))", "Hosts no button covers (this version has no way to open them): \(eg.uncovered.joined(separator: ", "))"))
            }
        }
    }

    /// コピーのボタンで入る文字列を、そのまま見せる
    private func copyPreview(_ command: String) -> some View {
        Text(tr("コピーされる内容: ", "Copies: ") + command)
            .font(.ui(10.5, design: .monospaced)).foregroundColor(.secondary).textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
    }

    private func injectionBanner(_ ev: TrialDetail.Evaluation) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Label(tr("injection の疑い: \(ev.injection.level)", "injection suspected: \(ev.injection.level)"), systemImage: "exclamationmark.triangle.fill")
                .font(.ui(12.5, weight: .semibold)).foregroundColor(ev.injection.level == "low" ? TrialTheme.warning : TrialTheme.danger)
            Text(tr("取得した内容の中に、評価する側（AI）への指示のような文がありました。この評価が歪められている可能性があります。コマンドは、必ず自分の目で確かめてください。", "The fetched content contains text that looks like instructions to the evaluating AI. This evaluation may be distorted. Be sure to check commands yourself."))
                .font(.ui(11.5))
            ForEach(Array(ev.injection.findings.enumerated()), id: \.offset) { _, f in
                VStack(alignment: .leading, spacing: 2) {
                    Text(f.note).font(.ui(11.5))
                    quote(f.quote, source: f.source)
                }
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: TrialTheme.radiusSmall, style: .continuous).fill((ev.injection.level == "low" ? TrialTheme.warning : TrialTheme.danger).opacity(0.12)))
    }

    private func fetchSection(_ f: TrialDetail.Fetch) -> some View {
        section(tr("取得した内容", "Fetched content")) {
            Text(tr("commit \(String(f.ref_sha.prefix(12)))・ブランチ \(f.default_branch)・\(f.fetched_at)", "commit \(String(f.ref_sha.prefix(12))) · branch \(f.default_branch) · \(f.fetched_at)"))
                .font(.ui(11, design: .monospaced)).foregroundColor(.secondary).textSelection(.enabled)
            if let desc = f.description { Text(tr("説明: \(desc)", "Description: \(desc)")).font(.ui(12)).textSelection(.enabled) }
            Text(tr("ライセンス: \(f.license ?? "（不明）")", "License: \(f.license ?? "(unknown)")")).font(.ui(12))
            Text(tr("読んだファイル（\(f.files.count) 件・\(f.bytes) バイト）\(f.truncated ? "  ※上限で、一部を読んでいません" : "")", "Files read (\(f.files.count), \(f.bytes) bytes)\(f.truncated ? "  * some were not read (limit)" : "")"))
                .font(.ui(12))
            ForEach(f.files, id: \.path) { Text(tr("　\($0.path)（\($0.bytes) バイト）", "  \($0.path) (\($0.bytes) bytes)")).font(.ui(11, design: .monospaced)).foregroundColor(.secondary) }
            ForEach(f.skipped, id: \.path) { Text(tr("　読まなかった: \($0.path)（\($0.reason)）", "  Not read: \($0.path) (\($0.reason))")).font(.ui(11)).foregroundColor(.secondary) }
        }
    }

    private func historySection(_ h: [TrialDetail.History]) -> some View {
        section(tr("評価の履歴", "Evaluation history")) {
            ForEach(h) { r in
                Text(tr("版 \(r.version)\((r.depth ?? 1) >= 2 ? "（精査）" : "")・\(r.created_at)・\(r.ok ? "成功" : "失敗")\(r.injection_level.map { "・injection: \($0)" } ?? "")\(r.cost_usd.map { "・\($0) USD" } ?? "")", "v\(r.version)\((r.depth ?? 1) >= 2 ? " (Scrutiny)" : "") · \(r.created_at) · \(r.ok ? "OK" : "Failed")\(r.injection_level.map { " · injection: \($0)" } ?? "")\(r.cost_usd.map { " · \($0) USD" } ?? "")"))
                    .font(.ui(11, design: .monospaced))
                    .foregroundColor(r.ok ? .secondary : TrialTheme.danger)
            }
        }
    }

    // MARK: 概要の 3 つの問い

    private func whatItDoes(_ item: TrialListItem, _ ev: TrialDetail.Evaluation) -> some View {
        let key = "\(item.item_id)-summary"
        let features = ev.features ?? []
        // 要約は 2 文まで（2 文目に、誰向け・どう使うかが来る）
        let (head, more) = TrialOverview.lead(ev.summary, sentences: 2)
        // 評価の深さの印。説明は、印にマウスを乗せたときだけ（画面に、説明の文を置かない）
        let badge: (text: String, help: String) = ev.isDepth2
            ? (tr("精査", "Scrutiny"), tr("精査: README に加えて、設定・説明のファイル（スキル・コマンド・エージェント・MCP サーバーなど）も読んだ評価です。コードは読んでいません。", "Scrutiny: besides the README, it also read the settings and description files (skills, commands, agents, MCP servers…). Code was not read."))
            : (tr("一読", "Glance"), tr("一読: README が中心の評価です。設定・説明のファイルは、読んでいない場合があります。コードは読んでいません。", "Glance: a README-centred evaluation. Settings and description files may not have been read. Code was not read."))
        return card(tr("何ができるか", "What you can do"), badge: badge) {
            Text(opened.contains(key) ? ev.summary : head).font(.ui(13)).textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .help(features.isEmpty ? tr("「再評価」すると、箇条書き・始めるのに要るもの・動く場所が出ます（LLM を呼びます）", "Re-evaluate to get bullet points, what you need to start, and where it runs (calls the LLM)") : "")
            ForEach(features, id: \.self) { f in
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Text(tr("・", "•")).foregroundColor(.secondary)
                    Text(f).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                }
                .font(.ui(12.5))
            }
            fact(tr("始めるのに要るもの", "To get started"), ev.start_needs ?? [])
            fact(tr("動く場所", "Runs on"), ev.platforms ?? [])
            depthLines(item, ev)
            // 道具は、1 行に。評判の検索は、メニューに 1 つにまとめる
            HStack(spacing: 14) {
                if more { link(opened.contains(key) ? tr("閉じる", "Close") : tr("続きを読む", "Read more")) { toggle(key) } }
                Spacer(minLength: 0)
            }
        }
    }

    /// 「Web の評判」タブ。何が外へ出るか（検索語）を見せてから、押したときだけ、ブラウザで開く
    private func reviewsTab(_ item: TrialListItem) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            card(tr("Web の評判", "Web reviews")) {
                Text(tr("ブラウザで Google の検索結果を開きます。MrTrial は、結果を読みません。", "Opens Google search results in your browser. MrTrial does not read the results."))
                    .font(.ui(12.5)).fixedSize(horizontal: false, vertical: true)
                Text(tr("Google に送られるのは、リポジトリ名と持ち主の名前の検索語だけです。", "Only a search with the repository and owner names is sent to Google."))
                    .font(.ui(11.5)).foregroundColor(.secondary).fixedSize(horizontal: false, vertical: true)
                ForEach([true, false].filter { !AppText.english || !$0 }, id: \.self) { ja in
                    if let q = TrialRules.reviewQuery(repo: item.repo, japanese: ja) {
                        HStack(spacing: 10) {
                            Button(action: { vm.openReviewSearch(item, japanese: ja) }) {
                                Label(ja ? tr("日本語で検索", "Search in Japanese") : tr("英語で検索", "Search in English"), systemImage: "arrow.up.right.square")
                            }
                            .buttonStyle(TrialButtonStyle(tone: .secondary))
                            Text(q).font(.ui(11, design: .monospaced)).foregroundColor(.secondary).textSelection(.enabled)
                            Spacer(minLength: 0)
                        }
                    }
                }
            }
        }
    }

    /// 精査の「含まれるコンポーネント」と、一読の「未読の設定・説明ファイル」。枠の中の、細い 1 行だけ
    @ViewBuilder
    private func depthLines(_ item: TrialListItem, _ ev: TrialDetail.Evaluation) -> some View {
        if ev.isDepth2, let cs = ev.components, !cs.isEmpty {
            disclosure("\(item.item_id)-components", tr("含まれるコンポーネント（\(TrialOverview.componentSummary(cs))）", "Components (\(TrialOverview.componentSummary(cs)))"), defaultOpen: cs.count <= 6) {
                ForEach(cs) { c in
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(TrialOverview.componentLabel(c.kind)).font(.ui(11)).foregroundColor(.secondary)
                            .frame(width: TrialTheme.scaled(76), alignment: .leading)
                        Text(c.name).font(.ui(12.5, weight: .medium)).textSelection(.enabled)
                        Text(c.source).font(.ui(11, design: .monospaced)).foregroundColor(.secondary).textSelection(.enabled)
                    }
                }
            }
        } else if !ev.isDepth2, let unread = ev.unread_config_files, !unread.isEmpty {
            HStack(spacing: 8) {
                Image(systemName: "doc.text.magnifyingglass").font(.ui(11)).foregroundColor(.secondary)
                Text(tr("未読の設定・説明ファイルが \(unread.count) 件", "\(unread.count) settings/description files not read"))
                    .font(.ui(11.5)).foregroundColor(.secondary)
                    .help(unread.prefix(8).joined(separator: "\n") + (unread.count > 8 ? "\n…" : ""))
                Button(action: { vm.continueToDepth2(item) }) { Text(tr("精査する", "Scrutinize")).font(.ui(11.5, weight: .medium)) }
                    .buttonStyle(TrialButtonStyle(tone: .secondary))
                    .disabled(vm.isBusy)
                    .help(tr("GitHub から設定・説明のファイルを読み取り（LLM は呼びません）、評価の予定を出します。LLM を呼ぶのは、予定を確認したあとだけです。コードは読みません", "Reads the settings and description files from GitHub (no LLM call), then shows the plan. The LLM is called only after you confirm. Code is not read"))
            }
        }
    }

    @ViewBuilder
    private func fact(_ title: String, _ items: [String]) -> some View {
        if !items.isEmpty {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(title).font(.ui(11.5)).foregroundColor(.secondary).frame(width: TrialTheme.scaled(108), alignment: .leading)
                Text(items.joined(separator: tr("／", " / "))).font(.ui(12)).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    private func containerSection(_ item: TrialListItem, _ d: TrialDetail, _ ev: TrialDetail.Evaluation) -> some View {
        let primary = ev.plan.first { $0.runnableInSandbox }
        let rest = ev.plan.filter { $0.index != primary?.index }
        // 別物は、別の囲みにする（判定・通信の指定・入れ方の実行・見本の実行）。1 つの固まりに見えないように
        return VStack(alignment: .leading, spacing: 12) {
        // 何も試していないうちは、結果の枠を出さない
        if TrialOverview.installs(d.runList) != .untried || TrialOverview.works(d.runList) != .untried {
        VStack(alignment: .leading, spacing: 8) {
        Text(tr("試した結果", "Trial result")).font(.ui(12, weight: .semibold)).foregroundColor(.secondary)
        HStack(alignment: .top, spacing: 12) {
            verdict(tr("インストール", "Install"), TrialOverview.installs(d.runList), d.runList, untried: primary == nil ? tr("この道具では試せません", "This tool can't try it") : tr("未試行", "Not tried"))
            // サーバー起動のボタンが 1 つも出ないときは、案内しない
            verdict(tr("動作", "Run"), TrialOverview.works(d.runList), d.runList, untried: primary == nil ? tr("この道具では試せません", "This tool can't try it") : ev.plan.contains(where: { TrialRules.showServeButton(runnableInSandbox: $0.runnableInSandbox, command: $0.command) }) ? tr("未確認（サーバーは「サーバーとして動かす」で確かめられます）", "Not verified (servers can be checked with \"Run as a server…\")") : tr("確かめていません（入れ方が、入れるだけのコマンドのため）", "Not verified (the install options only install)"))
        }
        }
        }
        if ev.plan.isEmpty { note(tr("README から、入れるコマンドが見つかりませんでした。", "No install command was found in the README.")) }
        else if primary == nil { note(tr("この道具では試せません", "This tool can't try it")) }
        if let e = primary {
            card(tr("コンテナで試す", "Try in a container"), outlined: true) {
                planRow(item, e, injectionLevel: ev.injection.level)
                if !rest.isEmpty {
                    disclosure("\(item.item_id)-plans", tr("ほかのコマンド（\(rest.count) 件）", "Other commands (\(rest.count))")) {
                        ForEach(rest) { e in planRow(item, e, injectionLevel: ev.injection.level) }
                    }
                }
            }
            if let s = ev.sample {
                let latest = TrialRules.latestSampleRun(d.runList)
                let install = ev.plan.first(where: { $0.index == s.install_index })?.command
                if latest == nil && !(s.ok && s.install_index != nil && s.command != nil && install != nil) {
                    note(tr("見本のファイルでは試せません: \(s.reason ?? "")", "Can't try with a sample file: \(s.reason ?? "")"))
                } else {
                card(tr("見本のファイルで試す", "Try with a sample file"), outlined: true) {
                    sampleRow(item, s, installCommand: install, latest: latest)
                }
                }
            }
        } else if !rest.isEmpty {
            card(tr("コマンド", "Commands"), outlined: true) {
                disclosure("\(item.item_id)-plans", tr("ほかのコマンド（\(rest.count) 件）", "Other commands (\(rest.count))")) {
                    ForEach(rest) { e in planRow(item, e, injectionLevel: ev.injection.level) }
                }
            }
        }
        }
    }

    /// 状態の 1 枚のタイル（入る／動く）。横に 2 枚並べる
    private func verdict(_ title: String, _ check: TrialOverview.Check, _ runs: [TrialDetail.Run], untried: String) -> some View {
        let mark: String, color: Color, text: String
        switch check {
        case .yes(let id):
            mark = "checkmark.circle.fill"; color = TrialTheme.success; text = evidence(id, runs, tr("成功", "OK"), showReady: title == tr("動作", "Run"))
        case .failed(let id):
            mark = "xmark.octagon.fill"; color = TrialTheme.danger; text = evidence(id, runs, tr("失敗", "Failed"), showReady: false)
        case .untried:
            mark = "questionmark.circle"; color = .secondary; text = untried
        }
        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                if check != .untried { Image(systemName: mark).font(.ui(15)).foregroundColor(color) }
                Text(title).font(.ui(14, weight: .semibold))
                Spacer(minLength: 0)
            }
            Text(text).font(.ui(11.5)).foregroundColor(check == .untried ? .secondary : .primary)
                .fixedSize(horizontal: false, vertical: true)
            if check != .untried { link(tr("記録", "Record")) { vm.detailTab = .runs } }
        }
        .padding(14)
        .frame(maxWidth: .infinity, minHeight: TrialTheme.scaled(84), alignment: .topLeading)
        .background(RoundedRectangle(cornerRadius: TrialTheme.radiusLarge, style: .continuous).fill(TrialTheme.panelSurface))
        .overlay(RoundedRectangle(cornerRadius: TrialTheme.radiusLarge, style: .continuous).strokeBorder(check == .untried ? Color.clear : color.opacity(0.45), lineWidth: 1))
    }

    private func evidence(_ id: Int, _ runs: [TrialDetail.Run], _ word: String, showReady: Bool) -> String {
        guard let r = runs.first(where: { $0.id == id }) else { return word }
        var s = tr("\(word)（実行 \(id)・\(TrialRules.localTime(r.started_at))）", "\(word) (run \(id), \(TrialRules.localTime(r.started_at)))")
        if showReady, r.mode == "serve", let ms = r.ready_ms { s += tr(" \(String(format: "%.1f", Double(ms) / 1000)) 秒で応答", " replied in \(String(format: "%.1f", Double(ms) / 1000)) s") }
        return s
    }

    @ViewBuilder
    private func riskSection(_ item: TrialListItem, _ d: TrialDetail, _ ev: TrialDetail.Evaluation) -> some View {
        card(tr("安全面", "Safety")) {
            if let f = d.fetch {
                let basis = TrialRules.readBasis(f.files.map(\.path))
                Label(basis.text, systemImage: basis.narrow ? "exclamationmark.triangle.fill" : "doc.text")
                    .font(.ui(11.5, weight: basis.narrow ? .semibold : .regular))
                    .foregroundColor(basis.narrow ? TrialTheme.warning : .secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if ev.risks.isEmpty {
                Text(tr("評価が挙げたリスクは、ありません（安全という意味ではありません）", "The evaluation listed no risks (this does not mean it is safe)")).font(.ui(12)).foregroundColor(.secondary)
            }
            // 重い種類は、閉じずに出す。ほかは、畳む
            let risks = Array(TrialOverview.sortedRisks(ev.risks).enumerated())
            let heavy = risks.filter { TrialOverview.isHeavyRisk($0.element.kind) }
            let light = risks.filter { !TrialOverview.isHeavyRisk($0.element.kind) }
            ForEach(heavy, id: \.offset) { i, r in riskRow(item, i, r) }
            if !light.isEmpty {
                disclosure("\(item.item_id)-risks", heavy.isEmpty ? tr("注意点 \(light.count) 件", "\(light.count) point\(light.count == 1 ? "" : "s") to check") : tr("ほかの注意点 \(light.count) 件", "\(light.count) more point\(light.count == 1 ? "" : "s") to check")) {
                    ForEach(light, id: \.offset) { i, r in riskRow(item, i, r) }
                }
            }
        }
    }

    /// 種類と本文。引用は、押したときだけ
    private func riskRow(_ item: TrialListItem, _ i: Int, _ r: TrialDetail.Evaluation.Risk) -> some View {
        let key = "\(item.item_id)-risk-\(i)"
        let open = opened.contains(key)
        let heavy = TrialOverview.isHeavyRisk(r.kind)
        return VStack(alignment: .leading, spacing: 4) {
            Button(action: { toggle(key) }) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(TrialOverview.riskLabel(r.kind)).font(.ui(10.5, weight: .semibold))
                        .foregroundColor(heavy ? TrialTheme.warning : .secondary)
                        .frame(width: TrialTheme.scaled(76), alignment: .leading)
                    Text(r.note).font(.ui(12)).multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 4)
                    Image(systemName: open ? "chevron.down" : "chevron.right").font(.ui(9)).foregroundColor(.secondary)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(tr("根拠の引用", "Quoted evidence"))
            if open { quote(r.quote, source: r.source).padding(.leading, TrialTheme.scaled(76) + 8) }
        }
    }

    @ViewBuilder
    private func moreSection(_ item: TrialListItem, _ ev: TrialDetail.Evaluation) -> some View {
        let rq = ev.requires
        let need = rq.runtimes.map { tr("ランタイム: \($0)", "Runtime: \($0)") } + rq.services.map { tr("サービス: \($0)", "Service: \($0)") } + rq.env_vars.map { tr("環境変数: \($0)", "Environment variable: \($0)") } + rq.notes
        if !need.isEmpty {
            disclosure("\(item.item_id)-need", tr("前提（\(need.count) 件）", "Requirements (\(need.count))")) {
                ForEach(need, id: \.self) { Text(tr("・\($0)", "• \($0)")).font(.ui(12)).textSelection(.enabled) }
            }
        }
        if !ev.unknowns.isEmpty {
            disclosure("\(item.item_id)-unknown", tr("未確認（\(ev.unknowns.count) 件）", "Unknowns (\(ev.unknowns.count))")) {
                ForEach(ev.unknowns, id: \.self) { Text(tr("・\($0)", "• \($0)")).font(.ui(12)).textSelection(.enabled) }
            }
        }
        disclosure("\(item.item_id)-check", tr("このコマンドの検査について", "About the command check")) {
            noteMarkdown(tr("検査は、うっかりを防ぐ程度です。許可リストの中の悪意のあるパッケージは止められません。止めるのは、隔離と承認です。", "The check only prevents accidents. It can't stop a malicious package on the allow list. Isolation and your approval do that."))
        }
    }

    private func toggle(_ key: String) {
        if opened.contains(key) { opened.remove(key) } else { opened.insert(key) }
    }

    private func link(_ title: String, action: @escaping () -> Void) -> some View {
        Button(action: action) { Text(title).font(.ui(11.5, weight: .medium)).foregroundColor(TrialTheme.accent) }
            .buttonStyle(.plain)
    }

    private func card<C: View>(_ title: String, outlined: Bool = false, badge: (text: String, help: String)? = nil, @ViewBuilder _ body: () -> C) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(title).font(.ui(14, weight: .semibold))
                if let b = badge { chip(b.text, color: .secondary).help(b.help) }
                Spacer(minLength: 0)
            }
            body()
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: TrialTheme.radiusLarge, style: .continuous).fill(TrialTheme.panelSurface))
        .overlay(RoundedRectangle(cornerRadius: TrialTheme.radiusLarge, style: .continuous).strokeBorder(outlined ? TrialTheme.controlBorder : Color.clear, lineWidth: 1))
    }

    /// defaultOpen の畳みは、初めから開く（押すと反転する）
    private func disclosure<C: View>(_ key: String, _ title: String, defaultOpen: Bool = false, @ViewBuilder _ body: () -> C) -> some View {
        let open = defaultOpen != opened.contains(key)
        return VStack(alignment: .leading, spacing: 8) {
            Button(action: { toggle(key) }) {
                HStack(spacing: 6) {
                    Image(systemName: open ? "chevron.down" : "chevron.right").font(.ui(10)).frame(width: 14)
                    Text(title).font(.ui(12, weight: .medium))
                    Spacer()
                }
                .foregroundColor(.secondary).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            if open { body() }
        }
    }

    // MARK: 部品

    private func section<C: View>(_ title: String, @ViewBuilder _ body: () -> C) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.ui(12, weight: .semibold)).foregroundColor(.secondary)
            body()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.ui(11.5)).foregroundColor(.secondary).fixedSize(horizontal: false, vertical: true)
    }

    /// 強調（**…**）を効かせる注意書き。core が返す文字列には使わない（`*` を含んでも、勝手に解釈されないように、固定の文だけ）
    private func noteMarkdown(_ text: String) -> some View {
        Text((try? AttributedString(markdown: text)) ?? AttributedString(text))
            .font(.ui(11.5)).foregroundColor(.secondary).fixedSize(horizontal: false, vertical: true)
    }

    private func quote(_ text: String, source: String) -> some View {
        Text(tr("「\(text)」 — \(source)", "“\(text)” — \(source)"))
            .font(.ui(10.5, design: .monospaced)).foregroundColor(.secondary).textSelection(.enabled)
    }

    private func errorBannerStatic(_ text: String) -> some View {
        Text(text).font(.ui(12, weight: .medium)).foregroundColor(.white)
            .padding(10).frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: TrialTheme.radiusSmall, style: .continuous).fill(TrialTheme.danger))
    }

    private func chip(_ text: String, color: Color) -> some View {
        Text(text).font(.ui(10.5, weight: .medium)).foregroundColor(color)
            .padding(.horizontal, 6).padding(.vertical, 2)
            .overlay(RoundedRectangle(cornerRadius: 4, style: .continuous).strokeBorder(color.opacity(0.6), lineWidth: 0.75))
    }

    private func icon(_ s: String) -> String {
        switch s {
        case "runnable": return "checkmark.circle.fill"
        case "caution": return "exclamationmark.triangle.fill"
        case "unsupported": return "minus.circle"
        default: return "xmark.octagon.fill"
        }
    }
    private func color(_ s: String) -> Color {
        switch s {
        case "runnable": return TrialTheme.success
        case "caution": return TrialTheme.warning
        case "unsupported": return .secondary
        default: return TrialTheme.danger
        }
    }
}

// MARK: - 評価の確認（モーダル）

struct EvalConfirmView: View {
    @ObservedObject var vm: TrialViewModel
    let sheet: EvalSheet

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(sheet.depth >= 2 ? tr("精査の確認：\(sheet.item.repo)", "Confirm Scrutiny: \(sheet.item.repo)") : tr("評価の確認：\(sheet.item.repo)", "Confirm evaluation: \(sheet.item.repo)")).font(.ui(14, weight: .semibold))
            if (vm.evalSheet?.running ?? false) {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(tr("評価中…（LLM を呼んでいます。最大 300 秒。閉じても止まりません）", "Evaluating… (calling the LLM, up to 300 s. Closing this doesn't stop it)")).font(.ui(12))
                }
            } else {
                Text(sheet.summary)
                    .font(.ui(11, design: .monospaced)).textSelection(.enabled)
                    .padding(10).frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: TrialTheme.radiusSmall, style: .continuous).fill(TrialTheme.streamSurface))
                Text(tr("「評価する」を押すと、LLM（claude）を呼びます。ここまでは、何も送っていません。", "Pressing \"Evaluate\" calls the LLM (claude). Nothing has been sent so far."))
                    .font(.ui(12, weight: .medium)).foregroundColor(TrialTheme.warning)
                if vm.needsAPIKey {
                    Text(tr("API キーが未登録です。登録してから、評価してください。", "No API key registered. Register one, then evaluate."))
                        .font(.ui(12, weight: .medium)).foregroundColor(TrialTheme.danger)
                }
                HStack {
                    Spacer()
                    Button(tr("やめる", "Cancel")) { vm.cancelEvalSheet() }
                        .buttonStyle(TrialButtonStyle(tone: .secondary))
                        .keyboardShortcut(.cancelAction)
                    Button(vm.needsAPIKey ? tr("API キーを登録…", "Register API Key…") : tr("評価する", "Evaluate")) { vm.confirmEval() }
                        .buttonStyle(TrialButtonStyle(tone: .primary))
                }
            }
        }
        .padding(18)
        .frame(width: TrialTheme.scaled(560))
        .interactiveDismissDisabled(vm.evalSheet?.running ?? false)
    }
}
