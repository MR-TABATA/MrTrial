import SwiftUI
import AppKit

extension Font {
    /// 基準のサイズに、倍率を掛けた文字（0.5pt 刻みに丸める）
    static func ui(_ size: CGFloat, weight: Font.Weight = .regular, design: Font.Design = .default) -> Font {
        .system(size: (size * TrialTheme.fontScale * 2).rounded() / 2, weight: weight, design: design)
    }
}

/// 見た目の設定（いずれ config の項目にする）
struct TrialAppearance: Equatable {
    var fontScale: CGFloat = 1.2
    var lineSpacing: CGFloat = 5
    /// 左の一覧の初めの幅（pt）。窓で境目を動かすと、その幅を覚える
    var listWidth: CGFloat = 326
}

// MARK: - Design Tokens (Operate Mode · Native macOS Semantic Palette)

enum TrialTheme {
    /// ダーク・コンソール。アプリは暗い外観に固定する（main.swift で設定）
    /// 面は 3 段: 窓（いちばん奥）→ パネル → 入力・ログ（いちばん深い）
    static let windowSurface = Color(red: 0.051, green: 0.067, blue: 0.090)   // #0D1117
    static let panelSurface = Color(red: 0.086, green: 0.106, blue: 0.137)    // #161B23
    static let streamSurface = Color(red: 0.035, green: 0.047, blue: 0.063)   // #090C10
    static let subtleSeparator = Color.white.opacity(0.07)
    static let controlBorder = Color.white.opacity(0.15)

    /// アクセントは、操作の入口（主ボタン・選択・フォーカス）だけに使う青緑。状態色（緑・橙・赤）とは別の色相
    static let accent = Color(red: 0.31, green: 0.82, blue: 0.91)             // #4FD1E8
    /// アクセントの上に載せる文字（ほぼ黒の青）
    static let accentInk = Color(red: 0.02, green: 0.09, blue: 0.11)
    static let success = Color(red: 0.25, green: 0.73, blue: 0.31)            // #3FB950
    static let warning = Color(red: 0.89, green: 0.63, blue: 0.03)            // #E3A008
    static let danger = Color(red: 0.97, green: 0.32, blue: 0.29)             // #F85149

    /// 好みで変える見た目の値。今は既定値のまま。config を読むようになったら、
    /// 画面を作る前（起動時）に、ここへ入れる（後から変えても、表示中の画面は変わらない）
    static var appearance = TrialAppearance()
    /// 文字の倍率。画面の文字は、すべて `Font.ui(_:)` を通す
    static var fontScale: CGFloat { appearance.fontScale }
    /// 折り返した文の、行の間に足す余白（pt）
    static var lineSpacing: CGFloat { appearance.lineSpacing }

    /// 文字に合わせて広げる寸法（ラベル列・ペイン・シートの幅など）
    static func scaled(_ value: CGFloat) -> CGFloat { (value * fontScale).rounded() }

    /// 角丸は小さく鋭く（道具の面）
    static let radiusSmall: CGFloat = 4
    static let radiusMedium: CGFloat = 6
    static let radiusLarge: CGFloat = 8

    /// モーション（150-220ms の状態伝達トランジション）
    static let quickTransition: Animation = .easeOut(duration: 0.18)
}

// MARK: - Native Action Button Style (default / hover / pressed / disabled を完備)

enum TrialButtonTone {
    case primary
    case secondary
    case destructive
    case warning
    case quiet
}

struct TrialButtonStyle: ButtonStyle {
    let tone: TrialButtonTone
    @State private var isHovered: Bool = false
    @Environment(\.isEnabled) private var isEnabled

    private var shape: RoundedRectangle {
        RoundedRectangle(cornerRadius: TrialTheme.radiusSmall + 1, style: .continuous)
    }

    func makeBody(configuration: Configuration) -> some View {
        let pressed = configuration.isPressed
        configuration.label
            .labelStyle(TrialCompactLabelStyle())
            .font(.ui(12, weight: tone == .primary || tone == .destructive ? .semibold : .medium))
            .padding(.horizontal, 13)
            .padding(.vertical, 6.5)
            .foregroundColor(foregroundColor)
            .background(shape.fill(backgroundColor(pressed: pressed)))
            .overlay(shape.strokeBorder(borderColor, lineWidth: 1))
            // 主ボタンだけ、アクセントの影（下に落ちる。広がりすぎない）
            .shadow(color: tone == .primary && isEnabled && !pressed ? TrialTheme.accent.opacity(isHovered ? 0.32 : 0.18) : .clear,
                    radius: isHovered ? 7 : 4, x: 0, y: 2)
            .scaleEffect(pressed ? 0.98 : 1.0)
            .opacity(isEnabled ? 1.0 : 0.4)
            .contentShape(shape)
            .onHover { isHovered = $0 }
            .animation(.easeOut(duration: 0.14), value: isHovered)
            .animation(.easeOut(duration: 0.1), value: pressed)
    }

    private var foregroundColor: Color {
        switch tone {
        case .primary: return TrialTheme.accentInk
        case .destructive: return TrialTheme.danger
        case .warning: return TrialTheme.warning
        case .secondary: return Color(nsColor: .labelColor)
        case .quiet: return isHovered ? Color(nsColor: .labelColor) : Color(nsColor: .secondaryLabelColor)
        }
    }

    private func backgroundColor(pressed: Bool) -> Color {
        switch tone {
        case .primary:
            return pressed ? TrialTheme.accent.opacity(0.78) : (isHovered ? TrialTheme.accent.opacity(0.92) : TrialTheme.accent)
        case .destructive:
            return TrialTheme.danger.opacity(pressed ? 0.24 : (isHovered ? 0.16 : 0.08))
        case .warning:
            return TrialTheme.warning.opacity(pressed ? 0.24 : (isHovered ? 0.16 : 0.08))
        case .secondary:
            return Color.white.opacity(pressed ? 0.10 : (isHovered ? 0.07 : 0.03))
        case .quiet:
            return Color.white.opacity(pressed ? 0.08 : (isHovered ? 0.05 : 0))
        }
    }

    private var borderColor: Color {
        switch tone {
        case .primary: return Color.white.opacity(0.22)
        case .destructive: return TrialTheme.danger.opacity(isHovered ? 0.75 : 0.45)
        case .warning: return TrialTheme.warning.opacity(isHovered ? 0.7 : 0.4)
        case .secondary: return isHovered ? TrialTheme.accent.opacity(0.7) : TrialTheme.controlBorder
        case .quiet: return .clear
        }
    }
}

/// アイコンと文字の間を詰める（既定の Label は、ボタンの中で間隔が広い）
struct TrialCompactLabelStyle: LabelStyle {
    func makeBody(configuration: Configuration) -> some View {
        HStack(spacing: 5.5) {
            configuration.icon
            configuration.title
        }
    }
}

// MARK: - タブ（セグメント型・選択の台が滑る）

struct TrialTabItem<Tag: Hashable>: Identifiable {
    let tag: Tag
    let title: String
    var icon: String? = nil
    /// 件数など（0 や空なら出さない）
    var badge: String? = nil
    /// 動いているものがある印（緑の点。点滅はさせない）
    var live: Bool = false
    var accessibility: String? = nil
    var id: Tag { tag }
}

struct TrialTabBar<Tag: Hashable>: View {
    @Binding var selection: Tag
    let items: [TrialTabItem<Tag>]
    @Namespace private var indicator
    @State private var hovered: Tag?

    var body: some View {
        HStack(spacing: 4) {
            ForEach(items) { item in
                let selected = item.tag == selection
                Button(action: { withAnimation(.spring(response: 0.3, dampingFraction: 0.88)) { selection = item.tag } }) {
                    VStack(spacing: 0) {
                        HStack(spacing: 7) {
                            if let icon = item.icon {
                                Image(systemName: icon).font(.ui(12, weight: .medium))
                                    .foregroundColor(selected ? TrialTheme.accent : .secondary)
                            }
                            Text(item.title).font(.ui(13, weight: selected ? .semibold : .regular))
                            if let b = item.badge, !b.isEmpty {
                                Text(b)
                                    .font(.ui(11, weight: .semibold, design: .monospaced)).monospacedDigit()
                                    .padding(.horizontal, 6).padding(.vertical, 1)
                                    .background(RoundedRectangle(cornerRadius: 3, style: .continuous)
                                        .fill(selected ? TrialTheme.accent.opacity(0.18) : Color.white.opacity(0.08)))
                                    .foregroundColor(selected ? TrialTheme.accent : .secondary)
                            }
                            if item.live {
                                Circle().fill(TrialTheme.success).frame(width: 7, height: 7)
                            }
                        }
                        .padding(.horizontal, 12).padding(.top, 8).padding(.bottom, 9)
                        // 下線: 選んだタブの下を、アクセントの線が滑る
                        ZStack {
                            if selected {
                                Rectangle().fill(TrialTheme.accent).frame(height: 2)
                                    .matchedGeometryEffect(id: "tab-underline", in: indicator)
                            } else {
                                Rectangle().fill(Color.clear).frame(height: 2)
                            }
                        }
                    }
                    .foregroundColor(selected ? Color(nsColor: .labelColor) : Color(nsColor: .secondaryLabelColor))
                    .background(hovered == item.tag && !selected ? Color.white.opacity(0.04) : Color.clear)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .fixedSize(horizontal: true, vertical: false)
                .onHover { inside in hovered = inside ? item.tag : (hovered == item.tag ? nil : hovered) }
                .accessibilityLabel(item.accessibility ?? item.title)
                .accessibilityAddTraits(selected ? .isSelected : [])
            }
            Spacer(minLength: 0)
        }
        .overlay(alignment: .bottom) { Rectangle().fill(TrialTheme.subtleSeparator).frame(height: 1) }
        .fixedSize(horizontal: false, vertical: true)
    }
}
