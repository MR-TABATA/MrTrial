import Foundation
import Security

/// API キーの置き場。試験では、偽物に差し替える（本物のキーチェーンに触れない）
protocol APIKeyStore {
    /// 登録があるか。キーの中身は読まない
    func exists() -> Bool
    /// 未登録は nil。読めなかったとき（アクセスの拒否など）は、理由を投げる
    func read() throws -> String?
    /// 登録と更新
    func save(_ key: String) throws
    func delete() throws
}

struct APIKeyError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

enum APIKeyRules {
    /// 前後の空白を落として、形を確かめる（基準は MrCodeReview と同じ）
    static func validate(_ input: String) throws -> String {
        let key = input.trimmingCharacters(in: .whitespacesAndNewlines)
        if key.isEmpty { throw APIKeyError(message: tr("キーが空です", "The key is empty")) }
        if key.count < 20 || key.count > 400 {
            throw APIKeyError(message: tr("キーの長さが合いません（20〜400 文字）。貼り付けの途中で切れていないか確かめてください", "Unexpected key length (20–400 characters). Check that the whole key was pasted"))
        }
        if !key.unicodeScalars.allSatisfy({ (0x21...0x7e).contains($0.value) }) {
            throw APIKeyError(message: tr("キーに使えない文字（空白・改行・日本語など）が入っています", "The key contains characters that aren't allowed (spaces, line breaks, non-ASCII)"))
        }
        return key
    }
}

/// macOS のキーチェーン
struct KeychainAPIKeyStore: APIKeyStore {
    var service = "com.hitoshi.mrtrial"
    private let account = "anthropic-api-key"

    private var query: [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: service,
         kSecAttrAccount as String: account]
    }

    func exists() -> Bool {
        var q = query
        q[kSecReturnAttributes as String] = true
        var item: CFTypeRef?
        // 「無い」以外の失敗は、登録ありとして扱う（読むときに、理由を出す。未登録と取り違えない）
        return SecItemCopyMatching(q as CFDictionary, &item) != errSecItemNotFound
    }

    func read() throws -> String? {
        var q = query
        q[kSecReturnData as String] = true
        var item: CFTypeRef?
        let status = SecItemCopyMatching(q as CFDictionary, &item)
        return try Self.key(status: status, item: item)
    }

    /// 読み出しの結果を分ける: 未登録は nil、失敗は理由つきのエラー
    static func key(status: OSStatus, item: CFTypeRef?) throws -> String? {
        if status == errSecItemNotFound { return nil }
        try check(status)
        guard let data = item as? Data, let key = String(data: data, encoding: .utf8) else {
            throw APIKeyError(message: tr("キーチェーンの API キーを読めない形式です。登録し直してください", "The API key in the Keychain can't be read. Register it again"))
        }
        return key
    }

    func save(_ key: String) throws {
        let value = [kSecValueData as String: Data(key.utf8)]
        var status = SecItemUpdate(query as CFDictionary, value as CFDictionary)
        if status == errSecItemNotFound {
            status = SecItemAdd(query.merging(value) { _, new in new } as CFDictionary, nil)
        }
        try Self.check(status)
    }

    func delete() throws {
        let status = SecItemDelete(query as CFDictionary)
        if status != errSecItemNotFound { try Self.check(status) }
    }

    private static func check(_ status: OSStatus) throws {
        guard status != errSecSuccess else { return }
        let why = SecCopyErrorMessageString(status, nil) as String? ?? "OSStatus \(status)"
        throw APIKeyError(message: tr("キーチェーンの操作に失敗しました: \(why)", "Keychain operation failed: \(why)"))
    }
}
