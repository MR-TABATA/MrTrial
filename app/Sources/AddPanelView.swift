import SwiftUI

/// 追加パネル: URL を貼れば登録、言葉を入れれば GitHub を検索する
struct AddPanelView: View {
    @ObservedObject var vm: TrialViewModel
    @FocusState private var focused: Bool

    private var isRegistration: Bool { TrialRules.isRegistration(vm.urls) }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 8) {
                Image(systemName: "magnifyingglass").font(.ui(14)).foregroundColor(.secondary).padding(.top, 5)
                TextField(tr("URL を貼るか、言葉で探す", "Paste a URL, or search by words"), text: $vm.urlText, axis: .vertical)
                    .textFieldStyle(.plain).font(.ui(14)).lineLimit(1...5)
                    .focused($focused)
                    .onSubmit { vm.submitAdd() }
                Button(isRegistration ? (vm.urls.count > 1 ? tr("\(vm.urls.count) 件を登録", "Add \(vm.urls.count)") : tr("登録", "Add")) : tr("検索", "Search")) { vm.submitAdd() }
                    .buttonStyle(TrialButtonStyle(tone: .primary))
                    .disabled(vm.urls.isEmpty || vm.isBusy || vm.searching)
            }
            .padding(10)
            .background(RoundedRectangle(cornerRadius: TrialTheme.radiusMedium, style: .continuous).fill(TrialTheme.streamSurface))
            .overlay(RoundedRectangle(cornerRadius: TrialTheme.radiusMedium, style: .continuous).strokeBorder(TrialTheme.controlBorder, lineWidth: 0.75))

            if let b = vm.banner { problem(b) }
            if let e = vm.searchError { problem(e) }
            ForEach(vm.addRejected, id: \.self) { problem(tr("登録できません: \($0)", "Couldn't add: \($0)")) }
            ForEach(vm.addNotes, id: \.self) { Text($0).font(.ui(11)).foregroundColor(.secondary) }

            if TrialRules.isPluginInstallOnly(vm.urlText) {
                problem(tr("install の行だけでは、リポジトリが分かりません。「/plugin marketplace add owner/repo」の行も貼ってください。", "An install line alone doesn't name a repository. Paste the “/plugin marketplace add owner/repo” line too."))
            }

            if vm.addPanelExpanded {
                if let p = vm.preview {
                    HStack(alignment: .top, spacing: 12) {
                        VStack(alignment: .leading, spacing: 0) { results }
                            .frame(width: TrialTheme.scaled(380))
                        Divider()
                        previewPane(p)
                    }
                } else {
                    results
                }
            } else {
                Text(tr("URL・owner/repo・「/plugin marketplace add …」の行は登録（何行でも）。言葉は GitHub を検索します。", "A URL, owner/repo or “/plugin marketplace add …” line is added (one per line). Words search GitHub."))
                    .font(.ui(11.5)).foregroundColor(.secondary)
            }

            HStack {
                Text(vm.addPanelExpanded ? tr("行を押すと README を読めます。検索は 1 分に 10 回、README と取得は合わせて 1 時間に 60 回まで（GitHub の制限）。", "Click a row to read its README. GitHub limits: 10 searches a minute; 60 README and fetch requests an hour.") : tr("Return で実行・Esc で閉じる", "Return to run, Esc to close"))
                    .font(.ui(10.5)).foregroundColor(.secondary)
                Spacer()
                Button(tr("閉じる", "Close")) { vm.showAdd = false }.buttonStyle(TrialButtonStyle(tone: .quiet)).keyboardShortcut(.cancelAction)
            }
        }
        .padding(16)
        // 登録だけのときは、中身の高さに合わせた小さいパネル
        .frame(width: TrialTheme.scaled(vm.addPanelExpanded ? (vm.preview == nil ? 620 : 1060) : 420),
               height: vm.addPanelExpanded ? TrialTheme.scaled(vm.preview == nil ? 470 : 600) : nil)
        .background(TrialTheme.windowSurface)
        .onAppear { focused = true }
    }

    @ViewBuilder
    private var results: some View {
        if vm.searching {
            HStack(spacing: 8) { ProgressView().controlSize(.small); Text(tr("検索中…", "Searching…")).font(.ui(12)) }
            Spacer()
        } else if let hits = vm.searchResults {
            if hits.isEmpty {
                Text(tr("見つかりませんでした。言葉を減らすと、広がります。", "Nothing found. Try fewer words.")).font(.ui(12)).foregroundColor(.secondary)
                Spacer()
            } else {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(hits) { h in row(h); Divider() }
                    }
                }
            }
        } else {
            Text(tr("例: owner/repo ／ https://github.com/owner/repo（何行でも）\n例: markdown editor ／ topic:terraform", "e.g. owner/repo / https://github.com/owner/repo (one per line)\ne.g. markdown editor / topic:terraform"))
                .font(.ui(11.5, design: .monospaced)).foregroundColor(.secondary)
            Spacer()
        }
    }

    private func row(_ h: TrialSearchResult.Hit) -> some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 8) {
                    Text(h.repo).font(.ui(12.5, weight: .semibold)).lineLimit(1).truncationMode(.middle)
                    Text(tr("★ \(h.stars)\(h.language.map { "・\($0)" } ?? "")・更新 \(String(h.updated_at.prefix(10)))", "★ \(h.stars)\(h.language.map { " · \($0)" } ?? "") · updated \(String(h.updated_at.prefix(10)))"))
                        .font(.ui(10.5)).foregroundColor(.secondary).lineLimit(1)
                }
                if let d = h.description {
                    Text(d).font(.ui(11.5)).foregroundColor(.secondary).lineLimit(2)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
            .onTapGesture { vm.showPreview(h) }
            .help(tr("README を読む", "Read the README"))
            .accessibilityAddTraits(.isButton)
            if h.registered {
                Text(tr("登録済み", "Added")).font(.ui(11)).foregroundColor(.secondary)
            } else {
                Button(tr("＋登録", "＋ Add")) { vm.add(hit: h) }
                    .buttonStyle(TrialButtonStyle(tone: .secondary))
                    .disabled(vm.isBusy)
            }
        }
        .padding(.vertical, 8)
        .background(vm.preview?.hit == h.repo ? TrialTheme.streamSurface : Color.clear)
    }

    private func previewPane(_ p: TrialViewModel.Preview) -> some View {
        let hit = vm.searchResults?.first { $0.repo == p.hit }
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Text(p.hit).font(.ui(13, weight: .semibold)).lineLimit(1).truncationMode(.middle)
                Spacer()
                if let h = hit {
                    Button(tr("GitHub で開く", "Open on GitHub")) { vm.openOnGitHub(h) }
                        .buttonStyle(TrialButtonStyle(tone: .quiet))
                    if h.registered {
                        Text(tr("登録済み", "Added")).font(.ui(11)).foregroundColor(.secondary)
                    } else {
                        Button(tr("＋登録", "＋ Add")) { vm.add(hit: h) }
                            .buttonStyle(TrialButtonStyle(tone: .primary))
                            .disabled(vm.isBusy)
                    }
                }
                Button(action: { vm.preview = nil }) { Image(systemName: "xmark") }
                    .buttonStyle(TrialButtonStyle(tone: .quiet))
                    .accessibilityLabel(tr("README を閉じる", "Close README"))
            }
            switch p.state {
            case .loading:
                HStack(spacing: 8) { ProgressView().controlSize(.small); Text(tr("読み込み中…", "Loading…")).font(.ui(12)) }
                Spacer()
            case .failed(let why):
                problem(why)
                Spacer()
            case .loaded(nil):
                Text(tr("README がありません。", "No README.")).font(.ui(12)).foregroundColor(.secondary)
                Spacer()
            case .loaded(let text?):
                ScrollView {
                    ReadmeBody(text: text, repo: p.hit, sha: "HEAD").id(p.hit)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func problem(_ text: String) -> some View {
        Text(text).font(.ui(11.5, weight: .medium)).foregroundColor(TrialTheme.danger)
            .textSelection(.enabled).lineLimit(4)
    }
}
