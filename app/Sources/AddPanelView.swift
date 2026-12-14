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

            if vm.addPanelExpanded {
                results
            } else {
                Text(tr("URL か owner/repo は登録（何行でも）。言葉は GitHub を検索します。", "A URL or owner/repo is added (one per line). Words search GitHub."))
                    .font(.ui(11.5)).foregroundColor(.secondary)
            }

            HStack {
                Text(vm.addPanelExpanded ? tr("Return で実行・Esc で閉じる。検索の言葉は GitHub に送られます（1 分に 10 回まで）。", "Return to run, Esc to close. Search words are sent to GitHub (up to 10 per minute).") : tr("Return で実行・Esc で閉じる", "Return to run, Esc to close"))
                    .font(.ui(10.5)).foregroundColor(.secondary)
                Spacer()
                Button(tr("閉じる", "Close")) { vm.showAdd = false }.buttonStyle(TrialButtonStyle(tone: .quiet)).keyboardShortcut(.cancelAction)
            }
        }
        .padding(16)
        // 登録だけのときは、中身の高さに合わせた小さいパネル
        .frame(width: TrialTheme.scaled(vm.addPanelExpanded ? 620 : 420),
               height: vm.addPanelExpanded ? TrialTheme.scaled(470) : nil)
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
            if h.registered {
                Text(tr("登録済み", "Added")).font(.ui(11)).foregroundColor(.secondary)
            } else {
                Button(tr("＋登録", "＋ Add")) { vm.add(hit: h) }
                    .buttonStyle(TrialButtonStyle(tone: .secondary))
                    .disabled(vm.isBusy)
            }
        }
        .padding(.vertical, 8)
    }

    private func problem(_ text: String) -> some View {
        Text(text).font(.ui(11.5, weight: .medium)).foregroundColor(TrialTheme.danger)
            .textSelection(.enabled).lineLimit(4)
    }
}
