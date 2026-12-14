import SwiftUI

/// API キーの登録・更新・削除。登録済みのキーは、画面に出さない
struct APIKeyView: View {
    @ObservedObject var vm: TrialViewModel
    @State private var input = ""
    @State private var confirmingDelete = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(tr("API キー（Anthropic）", "API Key (Anthropic)")).font(.ui(14, weight: .semibold))
            Text(tr("評価と翻訳は、この API キーで claude を呼びます。料金は、キーの持ち主の API 利用として数えられます。", "Evaluation and translation call claude with this API key. Usage is billed to the key's owner.")).font(.ui(12)).foregroundColor(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Label(vm.hasAPIKey ? tr("登録済み", "Registered") : tr("未登録", "Not registered"),
                  systemImage: vm.hasAPIKey ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
                .font(.ui(12, weight: .medium))
                .foregroundColor(vm.hasAPIKey ? TrialTheme.success : TrialTheme.warning)
            SecureField(vm.hasAPIKey ? tr("新しいキー（上書きします）", "New key (replaces the current one)") : "sk-ant-…", text: $input)
                .textFieldStyle(.roundedBorder)
                .onSubmit(save)
            if let e = vm.apiKeyError {
                Text(e).font(.ui(11.5)).foregroundColor(TrialTheme.danger).fixedSize(horizontal: false, vertical: true)
            }
            Text(tr("保存先は、この Mac のキーチェーンです。", "Stored in this Mac's Keychain.")).font(.ui(11)).foregroundColor(.secondary)
            HStack {
                if vm.hasAPIKey {
                    Button(tr("削除", "Delete")) { confirmingDelete = true }
                        .buttonStyle(TrialButtonStyle(tone: .warning))
                }
                Spacer()
                Button(tr("閉じる", "Close")) { vm.showAPIKey = false }
                    .buttonStyle(TrialButtonStyle(tone: .secondary))
                    .keyboardShortcut(.cancelAction)
                Button(vm.hasAPIKey ? tr("更新", "Update") : tr("登録", "Register"), action: save)
                    .buttonStyle(TrialButtonStyle(tone: .primary))
                    .disabled(input.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(18)
        .frame(width: TrialTheme.scaled(480))
        .alert(tr("API キーを削除しますか？", "Delete the API key?"), isPresented: $confirmingDelete) {
            Button(tr("削除", "Delete"), role: .destructive) { vm.deleteAPIKey() }
            Button(tr("やめる", "Cancel"), role: .cancel) {}
        }
    }

    private func save() {
        if vm.saveAPIKey(input) { input = "" }
    }
}
