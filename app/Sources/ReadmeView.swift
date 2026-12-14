import SwiftUI

/// 「README」タブ: 取得した README の全文を読む（通信も LLM もない）
struct ReadmeView: View {
    @ObservedObject var vm: TrialViewModel
    let item: TrialListItem
    let choices: TrialRules.ReadmeChoices
    /// 取得しなかった README があれば、その理由
    let skipped: [TrialDetail.Fetch.Skipped]
    /// 画像の相対の場所を解決するための、リポジトリと、取得した commit
    let repo: String
    let sha: String
    let openOnGitHub: () -> Void
    @State private var chosen: String?
    @State private var confirming = false

    private var readmes: [TrialDetail.Readme] { choices.list }
    private var language: String { TrialRules.languageName(vm.readmeLang) }
    private static let translateMaxBytes = 60_000

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                if readmes.count > 1 {
                    Picker("", selection: Binding(get: { current?.path ?? "" }, set: { chosen = $0 })) {
                        ForEach(readmes) { Text($0.path).tag($0.path) }
                    }
                    .labelsHidden().fixedSize()
                } else if let r = current {
                    Text(r.path).font(.ui(11, design: .monospaced)).foregroundColor(.secondary)
                }
                Spacer()
                Button(action: openOnGitHub) { Label(tr("GitHub で開く", "Open on GitHub"), systemImage: "safari") }
                    .buttonStyle(TrialButtonStyle(tone: .quiet))
            }
            translateBar
            if let r = current {
                Text(tr("GitHub 上の画像は、ここで読み込みます（通信します）。ほかの場所の画像は、押したときだけ。リンクは無効です。", "Images hosted on GitHub are loaded here (network). Others load only when you click. Links are disabled."))
                    .font(.ui(11)).foregroundColor(.secondary)
                ReadmeBody(text: r.text, repo: repo, sha: sha).id(r.path)
                skippedNote
            } else {
                Text(tr("README がありません。まだ取得していない場合は、取得すると読めます。", "No README. If you haven't fetched yet, fetch to read it."))
                    .font(.ui(12)).foregroundColor(.secondary)
                skippedNote
            }
        }
    }

    /// 利用者の言語の README も訳も無いときだけ出る。押して、確認してから、LLM を呼ぶ
    @ViewBuilder
    private var translateBar: some View {
        if vm.translatingItem == item.item_id {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(tr("\(language)に翻訳中…（claude）", "Translating into \(language)… (claude)")).font(.ui(12))
                Button(tr("中断", "Stop")) { vm.cancelTranslation() }.buttonStyle(TrialButtonStyle(tone: .warning))
            }
        } else if let source = choices.translatable {
            if source.text.utf8.count > Self.translateMaxBytes {
                Text(tr("長すぎるため、翻訳できません（上限 \(Self.translateMaxBytes) バイト）", "Too long to translate (limit \(Self.translateMaxBytes) bytes)")).font(.ui(11)).foregroundColor(.secondary)
            } else {
                Button(action: { if vm.needsAPIKey { vm.openAPIKey() } else { confirming = true } }) { Label(tr("\(language)に訳す", "Translate into \(language)"), systemImage: "character.bubble") }
                    .buttonStyle(TrialButtonStyle(tone: .secondary))
                    .disabled(vm.translatingItem != nil)
                    .help(vm.translatingItem != nil ? tr("ほかの品目を翻訳中です", "Another item is being translated") : tr("確認してから、LLM を呼びます", "Asks before calling the LLM"))
                    .alert(tr("\(language)に訳しますか？", "Translate into \(language)?"), isPresented: $confirming) {
                        Button(tr("訳す", "Translate")) { vm.translate(item) }
                        Button(tr("やめる", "Cancel"), role: .cancel) {}
                    } message: {
                        Text(tr("LLM（claude・既定のモデル）を呼びます。\n渡すのは \(source.path) の本文だけ（\(source.text.utf8.count) バイト）。\n費用と時間は未計測です。途中で中断できます。\n訳は保存して、同じ原文には再び呼びません。", "This calls the LLM (claude, default model).\nOnly the text of \(source.path) is sent (\(source.text.utf8.count) bytes).\nCost and time are not measured. You can stop it.\nThe translation is saved, so the same text is not sent again."))
                    }
            }
        }
    }

    /// 取得しなかった README は、最下部に、理由ごとに 1 行で
    @ViewBuilder
    private var skippedNote: some View {
        let byReason = Dictionary(grouping: skipped, by: \.reason)
        ForEach(byReason.keys.sorted(), id: \.self) { reason in
            Text(tr("取得していない README: \((byReason[reason] ?? []).map(\.path).joined(separator: "、"))（\(reason)）", "READMEs not fetched: \((byReason[reason] ?? []).map(\.path).joined(separator: ", ")) (\(reason))"))
                .font(.ui(10.5)).foregroundColor(.secondary)
        }
    }

    private var current: TrialDetail.Readme? { readmes.first { $0.path == chosen } ?? readmes.first }
}

struct ReadmeBody: View {
    let text: String
    /// 解析は、本文が変わったときだけ（画面の更新のたびには、しない）
    @State private var blocks: [MarkdownBlock] = []
    let repo: String
    let sha: String
    @State private var enlarged: EnlargedImage?

    init(text: String, repo: String, sha: String) {
        self.text = text
        self.repo = repo
        self.sha = sha
    }

    var body: some View {
        LazyVStack(alignment: .leading, spacing: 10) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, b in view(b) }
        }
        .textSelection(.enabled)
        .frame(maxWidth: TrialTheme.scaled(680), alignment: .leading)
        .task(id: text) { blocks = ReadmeMarkdown.parse(text) }
        .sheet(item: $enlarged) { big in
            EnlargedImageView(image: big.image) { enlarged = nil }
        }
    }

    @ViewBuilder
    private func view(_ block: MarkdownBlock) -> some View {
        switch block {
        case .heading(let level, let text):
            Text(ReadmeMarkdown.inline(text))
                .font(.ui(level == 1 ? 18 : (level == 2 ? 15.5 : 13.5), weight: .semibold))
                .padding(.top, level <= 2 ? 10 : 4)
        case .paragraph(let text):
            Text(ReadmeMarkdown.inline(text)).font(.ui(13)).fixedSize(horizontal: false, vertical: true)
        case .bullet(let depth, let marker, let text):
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(marker).font(.ui(13)).foregroundColor(.secondary)
                Text(ReadmeMarkdown.inline(text)).font(.ui(13)).fixedSize(horizontal: false, vertical: true)
            }
            .padding(.leading, CGFloat(depth) * 16)
        case .quote(let text):
            Text(ReadmeMarkdown.inline(text)).font(.ui(13)).foregroundColor(.secondary).padding(.leading, 12)
                .overlay(alignment: .leading) { Rectangle().fill(TrialTheme.controlBorder).frame(width: 2) }
        case .code(let text):
            mono(text)
        case .table(let rows):
            ReadmeTable(rows: rows)
        case .images(let images):
            ImageGroup(images: images, repo: repo, sha: sha) { enlarged = EnlargedImage(image: $0) }
        case .rule:
            Divider()
        }
    }

    /// 長い行は、横に送る（折り返すと、コードが読めなくなる）
    private func mono(_ text: String) -> some View {
        ScrollView(.horizontal, showsIndicators: true) {
            Text(text).font(.ui(11.5, design: .monospaced)).lineSpacing(2).padding(10)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: TrialTheme.radiusSmall, style: .continuous).fill(TrialTheme.streamSurface))
    }
}

/// 表。升目は見えていなくても全部作られるので、行は少しずつ出す
struct ReadmeTable: View {
    static let step = 50
    let rows: [[String]]
    @State private var shown = ReadmeTable.step

    var body: some View {
        let visible = Array(rows.prefix(shown))
        let columns = visible.map(\.count).max() ?? 0
        VStack(alignment: .leading, spacing: 6) {
            Grid(alignment: .topLeading, horizontalSpacing: 14, verticalSpacing: 6) {
                ForEach(Array(visible.enumerated()), id: \.offset) { i, row in
                    GridRow {
                        ForEach(0..<columns, id: \.self) { c in
                            Text(ReadmeMarkdown.inline(c < row.count ? row[c] : ""))
                                .font(.ui(12, weight: i == 0 ? .semibold : .regular))
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    if i < visible.count - 1 { Divider() }
                }
            }
            if rows.count > visible.count {
                let rest = rows.count - visible.count
                Button(tr("続きの \(min(rest, Self.step)) 行を表示（残り \(rest) 行）", "Show \(min(rest, Self.step)) more rows (\(rest) left)")) { shown += Self.step }
                    .buttonStyle(.plain).font(.ui(11)).foregroundColor(.secondary)
            }
        }
        .padding(10)
        .background(RoundedRectangle(cornerRadius: TrialTheme.radiusSmall, style: .continuous).strokeBorder(TrialTheme.controlBorder, lineWidth: 0.75))
    }
}

private struct EnlargedImage: Identifiable {
    let id = UUID()
    let image: NSImage
}

/// 拡大表示。窓の大きさいっぱいに出す。画像を押すか、Esc で閉じる
private struct EnlargedImageView: View {
    let image: NSImage
    let close: () -> Void
    private let area = NSApp.mainWindow?.contentView?.bounds.size ?? NSSize(width: 1100, height: 750)

    var body: some View {
        VStack(spacing: 10) {
            Image(nsImage: image).resizable().scaledToFit()
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .contentShape(Rectangle())
                .onTapGesture(perform: close)
            Button(tr("閉じる", "Close"), action: close).buttonStyle(TrialButtonStyle(tone: .secondary)).keyboardShortcut(.cancelAction)
        }
        .padding(14)
        .frame(width: max(600, area.width - 40), height: max(420, area.height - 40))
    }
}

/// 画像の塊。GitHub 上のものはサムネイルで出し、ほかの場所のもの（バッジなど）は 1 行にまとめて、押したときだけ読み込む
private struct ImageGroup: View {
    let images: [MarkdownImage]
    let repo: String
    let sha: String
    let enlarge: (NSImage) -> Void
    @State private var showExternal = false

    var body: some View {
        let all = images.map { ($0, ReadmeMarkdown.imageURL($0.source, repo: repo, sha: sha)) }
        let own = all.filter { $0.1.map(ReadmeMarkdown.isGitHubHosted) ?? true }
        let external = all.filter { $0.1.map { !ReadmeMarkdown.isGitHubHosted($0) } ?? false }
        VStack(alignment: .leading, spacing: 6) {
            grid(showExternal ? own + external : own)
            if !external.isEmpty && !showExternal {
                let hosts = Set(external.compactMap { $0.1?.host }).sorted().joined(separator: tr("、", ", "))
                Button(tr("外部の画像 \(external.count) 件を読み込む（\(hosts)）", "Load \(external.count) external images (\(hosts))")) { showExternal = true }
                    .buttonStyle(.plain).font(.ui(11)).foregroundColor(.secondary)
            }
        }
    }

    @ViewBuilder
    private func grid(_ items: [(MarkdownImage, URL?)]) -> some View {
        if !items.isEmpty {
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 140), spacing: 10, alignment: .topLeading)], alignment: .leading, spacing: 10) {
                ForEach(Array(items.enumerated()), id: \.offset) { _, i in
                    RemoteImage(image: i.0, url: i.1, enlarge: enlarge)
                }
            }
        }
    }
}

/// README の画像のサムネイル。Cookie などは送らない
private struct RemoteImage: View {
    let image: MarkdownImage
    let url: URL?
    let enlarge: (NSImage) -> Void
    @State private var loaded: ReadmeThumbnail?
    @State private var failed = false

    private nonisolated static let maxBytes = 8_000_000

    var body: some View {
        if let loaded = loaded {
            Button(action: { if let full = NSImage(data: loaded.data) { enlarge(full) } }) {
                Image(nsImage: loaded.image).resizable().scaledToFit()
                    .frame(maxWidth: min(loaded.width, 150), maxHeight: 84, alignment: .topLeading)
                    .clipShape(RoundedRectangle(cornerRadius: TrialTheme.radiusSmall))
                    .overlay(alignment: .bottomTrailing) {
                        // 押すと大きくなることの印（バッジのような小さい画像には、付けない）
                        if loaded.width >= 150 {
                            Image(systemName: "plus.magnifyingglass").font(.ui(11)).foregroundColor(.white)
                                .padding(4).background(Circle().fill(Color.black.opacity(0.6))).padding(5)
                        }
                    }
            }
            .buttonStyle(.plain)
            .onHover { if $0 { NSCursor.pointingHand.push() } else { NSCursor.pop() } }
            .help(image.alt.isEmpty ? tr("大きく見る", "Enlarge") : tr("\(image.alt)（大きく見る）", "\(image.alt) (enlarge)"))
        } else if let url = url, !failed {
            ProgressView().controlSize(.small).task { await load(url) }
        } else {
            Text(tr("画像を表示できません\(image.alt.isEmpty ? "" : ": \(image.alt)")", "Can't show image\(image.alt.isEmpty ? "" : ": \(image.alt)")")).font(.ui(11)).foregroundColor(.secondary)
        }
    }

    private func load(_ url: URL) async {
        let img = await Self.fetchImage(url)
        if Task.isCancelled { return }
        if let img = img { loaded = img } else { failed = true }
    }

    /// 取得と画像への変換は、画面とは別の所で
    private nonisolated static func fetchImage(_ url: URL) async -> ReadmeThumbnail? {
        guard let data = await CappedDownload.get(url, maxBytes: maxBytes) else { return nil }
        return ReadmeThumbnail.make(data)
    }
}
